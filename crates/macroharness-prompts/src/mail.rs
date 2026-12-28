//! Mail prompting: the mover reports the messages waiting in each microbox's
//! inbox; each is routed to one conversation of its microspace, whose agent
//! session (started for it if need be) gets a nudge, `check your macromail:
//! 3 new (navi, macs ×2)`, on its on-idle queue (`crate::idle`) while it has
//! mail it hasn't handled. The hub drives it (`hub::mail`); this is the state
//! and the rules, kept apart from sessions.
//!
//! - **Routing**, per message (`route`): a reply's `to-conversation` if that
//!   conversation exists; else the microbox's `recipient` if it exists; else
//!   the conversation of the microspace's latest live agent session, else its
//!   newest conversation; with none at all, a new one. Each is matched by
//!   its id or its stamp (`Known`: a package's id, `<slug>.agent`, holds
//!   none), and each key's stamp is kept (`Mail::stamps`)
//! - **The nudge** says what waits: the count, new or waiting, who from, and
//!   the ids when they fit a short line (`Mail::plan`)
//! - **The wait** (114029, 145030): three kinds of mail, urgent, normal and
//!   low (fx-macromail's `--low`; every copy is low)
//!   - **urgent:** due at once
//!   - **normal:** due once the oldest new normal message is `settle` old
//!     (3 seconds)
//!   - **low** (075434): never due on its own, and it starts no inactive
//!     agent; it waits for the agent's next turn, and rides in with any
//!     nudge, or is due once the oldest new low message is `low_max` old
//!     (15 minutes, the ceiling). Mail-deliver still sends it at once
//!   - **an address's own wait** (`Timing::settle_by`) holds its normal and
//!     low mail alike for that long
//!   - one nudge covers all that waits, whichever kind made it due; idle
//!     agent or busy alike, and a busy agent's goes at its turn's end, so
//!     mail that waited through a turn may go at once
//! - **Handled, by message id:** a message is handled once the agent reads,
//!   replies to or archives it, by any route, or it is gone; a turn nudged
//!   for it that ends without that, normally or not (an error, an
//!   interrupt, a failed read), is a failed nudge. An idle agent with
//!   mail not handled is nudged again after a growing wait (`backoff`),
//!   then every `repeat`; the same mail reported again doesn't nudge, and
//!   the nudge is withdrawn if its mail goes before it does
//! - **Any route reads** (000032, `reads`): a mail tool, `read-file` on a
//!   message or an `fx-macromail` command; each read counts only once its
//!   call's result comes back ok
//! - **The outcome** (000032): a nudged turn's end leaves its `Outcome`,
//!   handled or failed, why, and what became of each id, for the hub's log
//! - **A `mail-deliver`** (000032): unhandled mail is due its nudge at once,
//!   and its backoff begins again (`Mail::deliver_asked`)
//! - **Kept mail comes back** (153228): a message handled but still in the
//!   inbox `repeat` later is unhandled again and nudged at once, busy or
//!   idle, as waiting mail (`Nudge::keep_coming_back`)
//! - **Mail in the prompt** (135945): to a session whose MICA's `hello`
//!   names `mail-in-prompt` (`Mail::carries`), the nudge's line also
//!   carries `mail_ids`, the ids MICA reads into the turn itself: not all
//!   that waits, only the oldest that fit `CARRY_LIMIT` by file size
//!   (`Mail::carry`). A turn they started that ends normally counts exactly
//!   those as handled; one cut off is a failed nudge, as before. What is
//!   left gets the next nudge at once
//! - **Marks:** mail that can't be posted (held by a MICA outside the
//!   harness, its conversation stopped by a watcher, no agent to start) is
//!   marked instead, and clients are told (`mail-waiting`)
//!   - a stopped agent's own handled mail (read and kept, then the Stop)
//!     raises no mark (`Mail::keep_handled`, 015351)
//! - **Stale mail:** each waiting id's first-seen time is kept (`first_seen`);
//!   a key marked `NoAgent` is due to be raised again (its agent started)
//!   once its oldest id is `stale` old, then at the later steps of that
//!   ladder, then every `stale_every` (`Mail::stale_keys`); the hub's tick
//!   asks. A key whose every id its agent handled (`Mail::kept`: read and
//!   kept, say, then the agent exited) is never raised for them
//! - **Urgent mail** (fx-macromail 3.5: `--urgent`): a working agent (not
//!   at its prompt) is told of it mid-turn by an `urgent-mail` line, which
//!   MICA appends to its next tool result (`Mail::interject`); at most one
//!   such line per session per `urgent_gap`, each id once; mail landing
//!   inside the gap goes in one line at its end. An idle agent gets the
//!   nudge, which names urgent mail first

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use macroharness_spaces::conversations;
use macroharness_spaces::convo_rename::{captured, Failed};
pub use macroharness_wire::wire::MailReason as Reason;
use macroharness_wire::wire::SessionId;

mod reads;
pub use reads::{message_path, PendingRead, Route};

/// what a session is sent: "macromail", not "mail" (plain "check your mail"
/// confused an agent)
pub const PROMPT: &str = "check your macromail";

/// the longest nudge that still carries the message ids, in characters,
/// its instruction aside
pub const LINE_LIMIT: usize = 100;

/// what a nudge ends with: read it all, then decide (the agent's
/// `fx-macromail read --new` counts as handling every id it covered)
pub const INSTRUCTION: &str =
    ": read them all (fx-macromail read --new), then decide what to act on";

/// what a nudge ends with when it carries mail (152202): the mail is in the turn and archived at
/// its end, so no read; the fallback covers a turn that arrives without it
pub const INSTRUCTION_CARRIED: &str = ": the mail is in this turn below and archived when it ends, \
so don't read it (if none is there, read it with fx-macromail read --new), then decide what to act on";

/// when nudges go
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    /// how old the oldest new normal mail is before its nudge, so that one
    /// nudge gathers what comes meanwhile
    pub settle: Duration,
    /// the longest low mail waits, from the oldest new low message: its
    /// ceiling (low mail is otherwise never due on its own)
    pub low_max: Duration,
    /// an agent's own wait, by its address (`CODE/NAME`), for its normal and
    /// low mail alike, over the three above
    pub settle_by: BTreeMap<String, Duration>,
    /// how long an idle agent's unhandled mail waits for each further nudge,
    /// from the last one; after the last, none
    pub backoff: Vec<Duration>,
    /// how long it waits for each further nudge once the backoff is used up;
    /// zero: none
    pub repeat: Duration,
    /// mail marked `NoAgent` is raised again when its oldest id is this old,
    /// then at each later step, measured from when the id was first seen
    pub stale: Vec<Duration>,
    /// after the last of `stale`, the wait between further raises
    pub stale_every: Duration,
    /// the least time between two `urgent-mail` lines to one session
    pub urgent_gap: Duration,
}

impl Timing {
    pub const SETTLE: Duration = Duration::from_secs(3);
    pub const LOW_MAX: Duration = Duration::from_secs(15 * 60);
    pub const BACKOFF: [Duration; 3] = [
        Duration::from_secs(60),
        Duration::from_secs(5 * 60),
        Duration::from_secs(15 * 60),
    ];
    pub const REPEAT: Duration = Duration::from_secs(30 * 60);
    pub const STALE: [Duration; 3] = [
        Duration::from_secs(3 * 60),
        Duration::from_secs(10 * 60),
        Duration::from_secs(30 * 60),
    ];
    pub const STALE_EVERY: Duration = Duration::from_secs(30 * 60);
    pub const URGENT_GAP: Duration = Duration::from_secs(2 * 60);

    /// the agent at `address` (`CODE/NAME`)'s own wait, if it has one
    pub fn own(&self, address: Option<&str>) -> Option<Duration> {
        address.and_then(|address| self.settle_by.get(address)).copied()
    }

    /// the wait for normal mail to the agent at `address`: its own, else
    /// `settle`
    pub fn settle_for(&self, address: Option<&str>) -> Duration {
        self.own(address).unwrap_or(self.settle)
    }

    /// how old the oldest id is at stale step `step` (0 the first)
    pub fn stale_at(&self, step: usize) -> Duration {
        match self.stale.get(step) {
            Some(at) => *at,
            None => {
                let last = self.stale.last().copied().unwrap_or_default();
                last + self.stale_every * (step + 1 - self.stale.len()) as u32
            }
        }
    }

    /// the least time between stale step `step - 1` and `step`, so that
    /// mail long unread can't raise its key every tick
    fn stale_gap(&self, step: usize) -> Duration {
        match step.checked_sub(1) {
            None => Duration::ZERO,
            Some(before) => self.stale_at(step).saturating_sub(self.stale_at(before)),
        }
    }
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            settle: Self::SETTLE,
            low_max: Self::LOW_MAX,
            settle_by: BTreeMap::new(),
            backoff: Self::BACKOFF.to_vec(),
            repeat: Self::REPEAT,
            stale: Self::STALE.to_vec(),
            stale_every: Self::STALE_EVERY,
            urgent_gap: Self::URGENT_GAP,
        }
    }
}

/// one microbox, as the mover's `microboxes` report gives it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inbox {
    /// the microspace's directory, absolute
    pub path: String,
    /// the microspace's mail address, which ends its messages' ids
    pub address: Option<String>,
    /// the recipient conversation
    pub recipient: Option<String>,
    /// The human nominated the recipient (fx-macromail 0.6), rather than it
    /// following him
    pub nominated: bool,
    /// the waiting messages
    pub messages: Vec<Message>,
}

/// one waiting message, as the mover's report gives it
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    pub id: String,
    /// the conversation a reply is for
    pub to: Option<String>,
    /// sent `--urgent` (fx-macromail 3.5)
    pub urgent: bool,
    /// sent `--low`, or a copy (fx-macromail's low kind, 145029)
    pub low: bool,
    pub subject: Option<String>,
}

/// the inboxes of a `microboxes` report; `None` for any other line
pub fn report(payload: &Value) -> Option<Vec<Inbox>> {
    if payload.get("type").and_then(Value::as_str) != Some("microboxes") {
        return None;
    }
    let text = |value: &Value, field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let boxes = payload.get("microboxes").and_then(Value::as_array)?;
    Some(
        boxes
            .iter()
            .filter_map(|item| {
                let messages: Vec<Message> = item
                    .get("inbox_messages")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|message| {
                        Some(Message {
                            id: text(message, "id")?,
                            to: text(message, "to_conversation"),
                            urgent: message.get("urgent").and_then(Value::as_bool) == Some(true),
                            low: message.get("low").and_then(Value::as_bool) == Some(true),
                            subject: text(message, "subject"),
                        })
                    })
                    .collect();
                Some(Inbox {
                    path: text(item, "path")?,
                    address: text(item, "address"),
                    recipient: text(item, "recipient"),
                    nominated: item.get("nominated").and_then(Value::as_bool) == Some(true),
                    messages,
                })
            })
            .collect(),
    )
}

/// who a message is from, as its id says: `<stamp>-<from>-<to>.md`, `to`
/// being the inbox's `address`; none for an id of another shape
pub fn sender(id: &str, address: Option<&str>) -> Option<String> {
    let stem = id.strip_suffix(".md").unwrap_or(id);
    let (stamp, rest) = stem.split_once('-')?;
    if stamp.is_empty() || !stamp.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let from = address
        .and_then(|address| rest.strip_suffix(address)?.strip_suffix('-'))
        .or_else(|| rest.rsplit_once('-').map(|(from, _)| from))?;
    (!from.is_empty()).then(|| from.to_owned())
}

/// when a message was created, as its id says: the leading
/// `YYYYMMDDHHMMSS` is UTC; as epoch seconds, none for an id of another shape
/// (fx-macromail stamps every id it writes; only a file dropped in an inbox
/// by hand lacks it)
pub fn created(id: &str) -> Option<i64> {
    let stamp = id.get(..14)?;
    if !stamp.bytes().all(|b| b.is_ascii_digit()) || id.as_bytes().get(14) != Some(&b'-') {
        return None;
    }
    let num = |range: std::ops::Range<usize>| stamp[range].parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (hh, mm, ss) = (num(8..10)?, num(10..12)?, num(12..14)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // days from the civil date (Howard Hinnant's algorithm)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3_600 + mm * 60 + ss)
}

/// a Stop at `stopped_at` (epoch seconds) holds these messages: every one
/// was created by then. One whose id gives no time counts as created by
/// then (the Stop stands when in doubt); an empty set isn't held
pub fn held_by_stop<'a>(stopped_at: i64, ids: impl IntoIterator<Item = &'a String>) -> bool {
    let mut any = false;
    for id in ids {
        if created(id).is_some_and(|at| at > stopped_at) {
            return false;
        }
        any = true;
    }
    any
}

/// the command names the id `stem` as a whole word: not as the start of a
/// longer id (`…-arch-maha` in `…-arch-maha-2`), nor the end of one; `.md`,
/// a quote, a slash or a space may border it
pub fn names(command: &str, stem: &str) -> bool {
    if stem.is_empty() {
        return false;
    }
    let part = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    command.match_indices(stem).any(|(at, _)| {
        let before = command[..at].chars().next_back();
        let after = command[at + stem.len()..].chars().next();
        !before.is_some_and(part) && !after.is_some_and(part)
    })
}

/// which conversation a message's mail is for
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    /// an existing conversation, by its directory's name
    Conversation(String),
    /// the microspace has none: its mail starts one
    New,
}

impl Target {
    pub fn conversation(&self) -> Option<&str> {
        match self {
            Target::Conversation(id) => Some(id),
            Target::New => None,
        }
    }
}

/// a conversation mail can go to: its id in the listing (a package's path,
/// `comms.agent`, or an old folder's name) and its stamp, which a package's
/// id doesn't hold
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: String,
    pub stamp: String,
}

impl Known {
    /// an old folder's conversation: its stamp is in its name
    pub fn named(id: &str) -> Known {
        Known {
            id: id.to_owned(),
            stamp: conversations::stamp(id).to_owned(),
        }
    }

    /// `wanted` names it: its id, or a name with its stamp (`<stamp>-<slug>`,
    /// the stamp alone)
    pub fn answers(&self, wanted: &str) -> bool {
        self.id == wanted || self.stamp == conversations::stamp(wanted)
    }
}

/// the target for one message: `to_conversation`, else `recipient`, each if
/// it exists (`existing`, newest first); else `live`, the conversation of the
/// microspace's latest live agent session; else the newest; else a new one
pub fn route(
    to_conversation: Option<&str>,
    recipient: Option<&str>,
    live: Option<&str>,
    existing: &[Known],
) -> Target {
    route_files(to_conversation, recipient, live, existing, &[])
}

/// `route`, with the microspace's startable file conversations (`files`) also
/// there for `to_conversation` and `recipient` to name: a file's agent is
/// mailed by its address alone, never the newest fallback. Each is matched
/// by its id or its stamp (`Known::answers`)
pub fn route_files(
    to_conversation: Option<&str>,
    recipient: Option<&str>,
    live: Option<&str>,
    existing: &[Known],
    files: &[Known],
) -> Target {
    let find = |wanted: &str| {
        existing
            .iter()
            .chain(files)
            .find(|known| known.answers(wanted))
    };
    to_conversation
        .and_then(find)
        .or_else(|| recipient.and_then(find))
        .or_else(|| live.and_then(find))
        .or_else(|| existing.first())
        .map_or(Target::New, |known| Target::Conversation(known.id.clone()))
}

/// one microspace's mail for one target
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    /// the microspace's location
    pub microspace: String,
    pub target: Target,
}

/// where a key's mail stands
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// it is this session's, to be prompted about at its `prompt` gate
    Posted(SessionId),
    /// it couldn't be posted
    Marked(Reason),
    /// it came while this session's MICA exits for a Stop Now: it raises
    /// no mark, and is routed afresh once the session has ended
    Held(SessionId),
}

/// the mail state, between the mover's reports
#[derive(Debug, Default)]
pub struct Mail {
    /// the latest report's inboxes
    pub inboxes: Vec<Inbox>,
    /// each key's waiting message ids, as last routed
    pub messages: BTreeMap<Key, BTreeSet<String>>,
    /// each key with mail, and where it stands
    pub stages: BTreeMap<Key, Stage>,
    /// what each agent session has been nudged about, and how it went
    pub nudges: BTreeMap<SessionId, Nudge>,
    /// conversations a watcher stopped (a Stop, or its window closed), by
    /// microspace and stamp, with the Stop's time (UTC epoch seconds; a
    /// Stop Now's at its request, a close's at the session's end): its
    /// mail created by then isn't started for (`held_by_stop`), later mail
    /// is; until a session runs there again
    pub stopped: BTreeMap<(String, String), i64>,
    /// the marks as the clients were last told them, with their counts
    pub told: BTreeMap<Key, (Reason, usize)>,
    /// when each waiting message was first reported (a low id's: its stamp,
    /// capped at the ceiling)
    pub first_seen: BTreeMap<String, Instant>,
    /// each key raised again for being stale: how many times, and when last
    pub raised: BTreeMap<Key, (usize, Instant)>,
    /// each key's ids its agent handled, whichever session it ran in: they
    /// outlive the session (`Nudge::handled` doesn't), so the watchdog never
    /// starts an agent again for mail it read and kept
    pub kept: BTreeMap<Key, BTreeSet<String>>,
    /// the urgent mail each session was told of mid-turn
    pub urgent: BTreeMap<SessionId, Interjected>,
    /// each routed key's stamp, as the last routing found it (a package's
    /// id holds none)
    pub stamps: BTreeMap<Key, String>,
    /// held low keys already logged as held (075434)
    pub held_noted: BTreeSet<Key>,
    /// the sessions whose MICA reads its nudge's mail itself (its `hello`
    /// names `mail-in-prompt`): their nudges carry `mail_ids`
    pub carries: BTreeSet<SessionId>,
    /// each session's reads waiting for their calls' results, by `call`
    /// (`reads`)
    pub pending: BTreeMap<SessionId, BTreeMap<String, PendingRead>>,
}

/// the `hello` feature of a MICA that reads its nudge's mail into the turn
/// (fx-microprotocol's `docs/mail-in-prompt.md`)
pub const HELLO_FEATURE_MAIL_IN_PROMPT: &str = "mail-in-prompt";

/// the most a nudge carries, in bytes of the messages' files: MICA's cap
/// on the mail it shows in a turn (the design's 12 KB)
pub const CARRY_LIMIT: u64 = 12 * 1024;

/// one session's `urgent-mail` lines
#[derive(Debug, Default)]
pub struct Interjected {
    /// when the last line went
    pub at: Option<Instant>,
    /// the ids a line has named (only those still waiting are kept)
    pub ids: BTreeSet<String>,
    /// urgent mail waits for the gap to end: when to look again
    pub wake: Option<Instant>,
}

/// an `urgent-mail` line: what the agent reads, and the ids it covers
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Urgent {
    pub text: String,
    pub ids: Vec<String>,
}

impl Mail {
    /// the stamp of the key's conversation: as routed, else from its name
    pub fn stamp_of(&self, key: &Key) -> Option<String> {
        let id = key.target.conversation()?;
        Some(
            self.stamps
                .get(key)
                .cloned()
                .unwrap_or_else(|| conversations::stamp(id).to_owned()),
        )
    }

    /// the session the key's mail was posted to
    pub fn posted(&self, key: &Key) -> Option<&SessionId> {
        match self.stages.get(key) {
            Some(Stage::Posted(session)) => Some(session),
            _ => None,
        }
    }

    /// the ids of the mail posted to the session
    pub fn posted_to(&self, session: &str) -> BTreeSet<String> {
        self.messages
            .iter()
            .filter(|(key, _)| self.posted(key).is_some_and(|posted| posted == session))
            .flat_map(|(_, ids)| ids.iter().cloned())
            .collect()
    }

    /// a conversation of `microspace` was renamed (its stamp `stamp`, its
    /// directory now `renamed`): each key of it takes the new name, with its
    /// waiting ids, stage, raises and kept ids, so the next report routes
    /// to the same key and nothing is raised again. `told` keeps the old
    /// key, so the clients are told the mark moved
    pub fn renamed(&mut self, microspace: &str, stamp: &str, renamed: &str) {
        let stamps = self.stamps.clone();
        let moved = |key: &Key| -> Option<Key> {
            let stamp_of = |id: &str| {
                stamps
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| conversations::stamp(id).to_owned())
            };
            match &key.target {
                Target::Conversation(id)
                    if key.microspace == microspace
                        && stamp_of(id) == stamp
                        && id != renamed =>
                {
                    Some(Key {
                        microspace: key.microspace.clone(),
                        target: Target::Conversation(renamed.to_owned()),
                    })
                }
                _ => None,
            }
        };
        fn rekey<V>(map: &mut BTreeMap<Key, V>, moved: &impl Fn(&Key) -> Option<Key>) {
            let old: Vec<Key> = map
                .keys()
                .filter(|key| moved(key).is_some())
                .cloned()
                .collect();
            for key in old {
                if let (Some(value), Some(new)) = (map.remove(&key), moved(&key)) {
                    map.insert(new, value);
                }
            }
        }
        rekey(&mut self.messages, &moved);
        rekey(&mut self.stages, &moved);
        rekey(&mut self.raised, &moved);
        rekey(&mut self.kept, &moved);
        rekey(&mut self.stamps, &moved);
    }

    /// a report was routed (`messages` is now what it says): each message
    /// new to it is first seen now, and what has gone is forgotten
    pub fn note_seen(&mut self, now: Instant) {
        self.note_seen_aged(now, None);
    }

    /// `note_seen`, but a new low, non-urgent message is first seen as long
    /// ago as its id's stamp says (064808), so a restart does not restart
    /// its wait for the ceiling: `clock` is the time now as epoch seconds
    /// and the ceiling (`low_max`). The age is capped at the ceiling, which
    /// is old enough to be due at once, and a stamp that is missing or in
    /// the future counts as seen now. Normal mail is always seen now: its
    /// gather, an address's own wait and the stale ladder count from it
    pub fn note_seen_aged(&mut self, now: Instant, clock: Option<(i64, Duration)>) {
        let ids: BTreeSet<&String> = self.messages.values().flatten().collect();
        self.first_seen.retain(|id, _| ids.contains(id));
        let mut fresh = Vec::new();
        for id in ids {
            if self.first_seen.contains_key(id) {
                continue;
            }
            let seen = clock
                .filter(|_| {
                    self.message(id)
                        .is_some_and(|(_, message)| message.low && !message.urgent)
                })
                .and_then(|(epoch, low_max)| {
                    let age = u64::try_from(epoch - created(id)?).ok()?;
                    now.checked_sub(Duration::from_secs(age).min(low_max))
                })
                .unwrap_or(now);
            fresh.push((id.clone(), seen));
        }
        self.first_seen.extend(fresh);
        let messages = &self.messages;
        self.raised.retain(|key, _| messages.contains_key(key));
        self.kept.retain(|key, ids| {
            let waiting = messages.get(key);
            ids.retain(|id| waiting.is_some_and(|waiting| waiting.contains(id)));
            !ids.is_empty()
        });
    }

    /// a guard: the session's handled ids, as far as they wait, are kept, so a
    /// session that ends before the next `plan_for` folds them still leaves them
    /// kept (`count_read` already keeps each id it handles; 015351)
    pub fn keep_handled(&mut self, session: &str) {
        let Some(nudge) = self.nudges.get(session) else {
            return;
        };
        for (key, ids) in &self.messages {
            let read: Vec<String> = ids.intersection(&nudge.handled).cloned().collect();
            if !read.is_empty() {
                self.kept.entry(key.clone()).or_default().extend(read);
            }
        }
    }

    /// every id waiting for the key was handled by its agent
    fn all_kept(&self, key: &Key) -> bool {
        let kept = self.kept.get(key);
        self.messages.get(key).is_some_and(|ids| {
            ids.iter()
                .all(|id| kept.is_some_and(|kept| kept.contains(id)))
        })
    }

    /// when the key is next due for a stale raise: it is marked `NoAgent`,
    /// its oldest id has waited the next step of the ladder, and the last
    /// raise is the step's gap behind
    fn stale_due(&self, key: &Key, timing: &Timing) -> Option<Instant> {
        if self.stages.get(key) != Some(&Stage::Marked(Reason::NoAgent)) || self.all_kept(key) {
            return None;
        }
        let oldest = self
            .messages
            .get(key)?
            .iter()
            .filter_map(|id| self.first_seen.get(id))
            .min()?;
        let (step, last) = match self.raised.get(key) {
            Some((step, last)) => (*step, Some(*last)),
            None => (0, None),
        };
        let by_age = *oldest + timing.stale_at(step);
        Some(match last {
            Some(last) => by_age.max(last + timing.stale_gap(step)),
            None => by_age,
        })
    }

    /// whether the key's waiting mail is all low and none of it has reached
    /// the ceiling: it starts no inactive agent yet (075434)
    pub fn low_held(&self, key: &Key, now: Instant, timing: &Timing) -> bool {
        let Some(ids) = self.messages.get(key).filter(|ids| !ids.is_empty()) else {
            return false;
        };
        let all_low = ids
            .iter()
            .all(|id| self.message(id).is_some_and(|(_, message)| message.low && !message.urgent));
        let oldest = ids.iter().filter_map(|id| self.first_seen.get(id)).min();
        all_low && oldest.is_some_and(|first| now < *first + timing.low_max)
    }

    /// when a held low key (`low_held`: waiting, unstaged) reaches its
    /// ceiling
    fn low_ceiling(&self, key: &Key, timing: &Timing) -> Option<Instant> {
        if self.stages.contains_key(key) {
            return None;
        }
        let ids = self.messages.get(key).filter(|ids| !ids.is_empty())?;
        let all_low = ids
            .iter()
            .all(|id| self.message(id).is_some_and(|(_, message)| message.low && !message.urgent));
        let oldest = ids.iter().filter_map(|id| self.first_seen.get(id)).min()?;
        all_low.then_some(*oldest + timing.low_max)
    }

    /// the held low keys whose ceiling has come: the hub raises them, with no
    /// new report needed (075434)
    pub fn low_released(&self, now: Instant, timing: &Timing) -> Vec<Key> {
        self.messages
            .keys()
            .filter(|key| self.low_ceiling(key, timing).is_some_and(|at| now >= at))
            .cloned()
            .collect()
    }

    /// the keys marked `NoAgent` that are stale now, each counted as raised
    pub fn stale_keys(&mut self, now: Instant, timing: &Timing) -> Vec<Key> {
        let due: Vec<Key> = self
            .stages
            .keys()
            .filter(|key| self.stale_due(key, timing).is_some_and(|at| now >= at))
            .cloned()
            .collect();
        for key in &due {
            let step = self.raised.get(key).map_or(0, |(step, _)| *step);
            self.raised.insert(key.clone(), (step + 1, now));
        }
        due
    }

    /// when the next stale key comes due, for the hub's tick to wake at
    pub fn stale_wake(&self, timing: &Timing) -> Option<Instant> {
        let low = self.messages.keys().filter_map(|key| self.low_ceiling(key, timing));
        self.stages
            .keys()
            .filter_map(|key| self.stale_due(key, timing))
            .chain(low)
            .min()
    }

    /// the nudge the session's queue should hold now, if any, given whether
    /// it is at its `prompt` (a turn that ended is judged first); when the
    /// nudge is due later, `Nudge::wake` says when
    pub fn plan(
        &mut self,
        session: &str,
        idle: bool,
        now: Instant,
        timing: &Timing,
    ) -> Option<String> {
        self.plan_for(session, None, idle, now, timing)
    }

    /// `plan`, for the agent at `address` (`CODE/NAME`), whose wait may be
    /// its own (`Timing::own`)
    pub fn plan_for(
        &mut self,
        session: &str,
        address: Option<&str>,
        idle: bool,
        now: Instant,
        timing: &Timing,
    ) -> Option<String> {
        let waiting = self.posted_to(session);
        let kind = |pick: fn(&Message) -> bool| -> BTreeSet<String> {
            waiting
                .iter()
                .filter(|id| self.message(id).is_some_and(|(_, message)| pick(message)))
                .cloned()
                .collect()
        };
        let urgent = kind(|message| message.urgent);
        let low = kind(|message| message.low && !message.urgent);
        let arrivals = Arrivals {
            seen: &self.first_seen,
            urgent: &urgent,
            low: &low,
            own: timing.own(address),
        };
        let nudge = self.nudges.entry(session.into()).or_default();
        let cover = nudge.step(&waiting, idle, now, timing, &arrivals);
        // carried mail a turn read is kept, as a read's is (`command_run`)
        let counted = std::mem::take(&mut nudge.counted);
        for (key, ids) in &self.messages {
            let read: Vec<String> = ids.intersection(&counted).cloned().collect();
            if !read.is_empty() {
                self.kept.entry(key.clone()).or_default().extend(read);
            }
        }
        Some(self.nudge_text(session, &cover?))
    }

    /// the `urgent-mail` line to send the session now, if any: urgent mail
    /// posted to it that no line or nudge has named, while it is `busy` (a
    /// turn runs; an idle agent gets the nudge), and the gap since its last
    /// line has passed (else `Interjected::wake` says when). The caller
    /// sends it, then calls `interjected`
    pub fn interject(
        &mut self,
        session: &str,
        busy: bool,
        now: Instant,
        timing: &Timing,
    ) -> Option<Urgent> {
        let waiting = self.posted_to(session);
        let nudge = self.nudges.get(session);
        let fresh: Vec<String> = waiting
            .iter()
            .filter(|id| self.message(id).is_some_and(|(_, message)| message.urgent))
            .filter(|id| {
                nudge
                    .is_none_or(|nudge| !nudge.nudged.contains(*id) && !nudge.handled.contains(*id))
            })
            .cloned()
            .collect();
        // an entry only once there is urgent mail to track
        if let Some(state) = self.urgent.get_mut(session) {
            state.ids.retain(|id| waiting.contains(id));
            state.wake = None;
        }
        let sent = self.urgent.get(session);
        let fresh: Vec<String> = fresh
            .into_iter()
            .filter(|id| sent.is_none_or(|state| !state.ids.contains(id)))
            .collect();
        if fresh.is_empty() || !busy {
            return None;
        }
        let state = self.urgent.entry(session.into()).or_default();
        if let Some(next) = state.at.map(|at| at + timing.urgent_gap) {
            if now < next {
                state.wake = Some(next);
                return None;
            }
        }
        Some(Urgent {
            text: self.urgent_text(&fresh),
            ids: fresh,
        })
    }

    /// the session was sent an `urgent-mail` line for `ids`
    pub fn interjected(&mut self, session: &str, ids: &[String], now: Instant) {
        let state = self.urgent.entry(session.into()).or_default();
        state.at = Some(now);
        state.wake = None;
        state.ids.extend(ids.iter().cloned());
    }

    /// the soonest an `urgent-mail` line waits for
    pub fn urgent_wake(&self) -> Option<Instant> {
        self.urgent.values().filter_map(|state| state.wake).min()
    }

    /// what an `urgent-mail` line says: who from, the subject and the id of
    /// each, and to read them now
    fn urgent_text(&self, ids: &[String]) -> String {
        let stem = |id: &str| id.strip_suffix(".md").unwrap_or(id).to_owned();
        let each: Vec<String> = ids
            .iter()
            .map(|id| {
                let mut part = String::from("urgent mail");
                if let Some(from) = self.sender_of(id) {
                    part.push_str(&format!(" from {from}"));
                }
                if let Some(subject) = self.message(id).and_then(|(_, m)| m.subject.as_deref()) {
                    part.push_str(&format!(": \"{}\"", short_subject(subject)));
                }
                part.push_str(&format!(" ({})", stem(id)));
                part
            })
            .collect();
        let read = match ids {
            [id] => format!("Read it now (fx-macromail read --message {})", stem(id)),
            _ => "Read them now (fx-macromail read --new)".to_owned(),
        };
        format!(
            "[{}. {read}, then decide whether to change course before your next step.]",
            each.join("; ")
        )
    }

    /// the ids the session's nudge carries as `mail_ids`, if it went now:
    /// none unless its MICA reads them itself (`carries`); else its unhandled
    /// mail, oldest first, while their files fit `CARRY_LIMIT` in all (a
    /// message whose file can't be read is left out)
    pub fn carry(&self, session: &str) -> Vec<String> {
        if !self.carries.contains(session) {
            return Vec::new();
        }
        let handled = self.nudges.get(session).map(|nudge| &nudge.handled);
        let mut room = CARRY_LIMIT;
        let mut carried = Vec::new();
        // an id starts with its UTC time: their order is oldest first
        for id in self.posted_to(session) {
            if handled.is_some_and(|handled| handled.contains(&id)) {
                continue;
            }
            let Some(size) = self.message_size(&id) else {
                continue;
            };
            if size > room {
                break;
            }
            room -= size;
            carried.push(id);
        }
        carried
    }

    /// forget the session's posted ids whose files are gone from the inbox
    /// (archived since the last report, say by the agent's own end-of-turn
    /// check): the disk is the truth when a nudge goes. A key left with no
    /// ids goes too. True when anything was dropped (053319)
    pub fn drop_gone(&mut self, session: &str) -> bool {
        let gone: Vec<String> = self
            .posted_to(session)
            .into_iter()
            .filter(|id| self.message_size(id).is_none())
            .collect();
        if gone.is_empty() {
            return false;
        }
        let keys: Vec<Key> = self
            .messages
            .keys()
            .filter(|key| self.posted(key).is_some_and(|posted| posted == session))
            .cloned()
            .collect();
        for key in keys {
            let Some(ids) = self.messages.get_mut(&key) else {
                continue;
            };
            ids.retain(|id| !gone.contains(id));
            if ids.is_empty() {
                self.messages.remove(&key);
                self.stages.remove(&key);
            }
        }
        true
    }

    /// the size of a waiting message's file in its inbox, if it can be read
    fn message_size(&self, id: &str) -> Option<u64> {
        let (inbox, _) = self.message(id)?;
        let dir = Path::new(&inbox.path).join(".microspace/mail/inbox");
        let file = if id.ends_with(".md") {
            dir.join(id)
        } else {
            dir.join(format!("{id}.md"))
        };
        std::fs::metadata(file).ok().map(|meta| meta.len())
    }

    /// the session's nudge went, for all the mail it has unhandled now:
    /// what it covered, for the log
    pub fn sent(&mut self, session: &str, now: Instant, timing: &Timing) -> Sent {
        self.sent_carrying(session, &[], now, timing)
    }

    /// `sent`, the nudge carrying `carried` (`carry`'s ids): a turn it
    /// starts that ends normally counts them as handled
    pub fn sent_carrying(
        &mut self,
        session: &str,
        carried: &[String],
        now: Instant,
        timing: &Timing,
    ) -> Sent {
        let waiting = self.posted_to(session);
        let ids = self
            .nudges
            .entry(session.into())
            .or_default()
            .sent(&waiting, carried, now, timing);
        let (mut urgent, mut low) = (0, 0);
        let mut named = Vec::new();
        let mut kinds = Vec::new();
        for id in &ids {
            let kind = match self.message(id).map(|(_, message)| message) {
                Some(message) if message.urgent => {
                    urgent += 1;
                    "urgent"
                }
                Some(message) if message.low => {
                    low += 1;
                    "low"
                }
                _ => "normal",
            };
            kinds.push(kind);
            named.push(format!(
                "{} ({}, {kind})",
                id.strip_suffix(".md").unwrap_or(id),
                self.sender_of(id).unwrap_or_else(|| "?".to_owned())
            ));
        }
        Sent {
            named,
            kinds,
            urgent,
            normal: ids.len() - urgent - low,
            low,
            carried: carried.len(),
            oldest: ids
                .iter()
                .filter_map(|id| self.first_seen.get(id))
                .min()
                .map(|seen| now.saturating_duration_since(*seen)),
        }
    }

    /// an agent ran `command`: if it reads, replies to, archives or keeps mail
    /// waiting for the session (`fx-macromail read -m ID`), that mail is
    /// handled; `fx-macromail read --new` (`-n`) reads it all, so every id
    /// posted to the session and seen before the command ran (`first_seen`)
    /// is handled, and mail landing mid-read is still nudged
    ///
    /// Returns what an `archive` took from another session: each id it
    /// names that is posted to a session other than this one, with that
    /// session (evidence of one agent archiving another's mail)
    pub fn command_run(&mut self, session: &str, command: &str) -> Vec<(String, SessionId)> {
        let (ids, taken) = self.command_names(session, command);
        self.count_read(session, &ids, Route::Command);
        taken
    }

    /// the ids `command` reads, replies to, archives or keeps, of the mail posted
    /// to the session (as `command_run` counts them), and what an
    /// `archive` took from another session; nothing is counted yet: the
    /// hub counts them once the command's result is ok (`reads`)
    pub fn command_names(
        &self,
        session: &str,
        command: &str,
    ) -> (BTreeSet<String>, Vec<(String, SessionId)>) {
        let verb = |word: &str| command.split_whitespace().any(|part| part == word);
        if !command.contains("fx-macromail") || !(verb("read") || verb("archive") || verb("reply") || verb("keep"))
        {
            return (BTreeSet::new(), Vec::new());
        }
        // `read --new` is one command of the line (`head -n` is not it)
        let read_new = command.split(['|', ';', '&', '\n']).any(|part| {
            let words: Vec<&str> = part.split_whitespace().collect();
            words.contains(&"fx-macromail")
                && words.contains(&"read")
                && (words.contains(&"--new") || words.contains(&"-n"))
        });
        let named = |id: &str| names(command, id.strip_suffix(".md").unwrap_or(id));
        let first_seen = &self.first_seen;
        let mine_named = |id: &str| named(id) || (read_new && first_seen.contains_key(id));
        let mut taken = Vec::new();
        if verb("archive") {
            for (key, ids) in &self.messages {
                let Some(other) = self.posted(key).filter(|posted| posted.as_str() != session)
                else {
                    continue;
                };
                for id in ids.iter().filter(|id| named(id)) {
                    taken.push((id.clone(), other.to_owned()));
                }
            }
        }
        let mine: BTreeSet<String> = self
            .posted_to(session)
            .into_iter()
            .filter(|id| mine_named(id))
            .collect();
        (mine, taken)
    }

    /// a `mail-deliver` was asked (000032): each session with posted mail
    /// it hasn't handled is due its nudge at once, its backoff begun again.
    /// The sessions, for the hub to plan
    pub fn deliver_asked(&mut self) -> Vec<SessionId> {
        let sessions: BTreeSet<SessionId> = self
            .stages
            .values()
            .filter_map(|stage| match stage {
                Stage::Posted(session) => Some(session.clone()),
                Stage::Marked(_) | Stage::Held(_) => None,
            })
            .collect();
        let mut due = Vec::new();
        for session in sessions {
            let waiting = self.posted_to(&session);
            let nudge = self.nudges.entry(session.clone()).or_default();
            if waiting.iter().all(|id| nudge.handled.contains(id)) {
                continue;
            }
            nudge.asked = true;
            nudge.retries = 0;
            due.push(session);
        }
        due
    }

    /// how the session's last nudged turn ended, once, for the log
    pub fn take_outcome(&mut self, session: &str) -> Option<Outcome> {
        self.nudges.get_mut(session)?.outcome.take()
    }

    /// what the nudge says: the count, who from, the ids if they fit (within
    /// `LINE_LIMIT`, the instruction aside), and what to do: read it, or, for a session whose
    /// MICA carries mail, that it is in the turn
    fn nudge_text(&self, session: &str, cover: &Cover) -> String {
        let total = cover.ids.len();
        let count = if cover.fresh == total {
            format!("{total} new")
        } else if cover.fresh == 0 {
            format!("{total} waiting")
        } else {
            format!("{total} waiting, {} new", cover.fresh)
        };
        // urgent mail first: how many, and who from
        let mut urgent = 0;
        let mut urgent_from: Vec<String> = Vec::new();
        let mut names: Vec<(String, usize)> = Vec::new();
        for id in &cover.ids {
            let name = self.sender_of(id).unwrap_or_else(|| "other".into());
            if self.message(id).is_some_and(|(_, message)| message.urgent) {
                urgent += 1;
                if name != "other" && !urgent_from.contains(&name) {
                    urgent_from.push(name);
                }
                continue;
            }
            match names.iter_mut().find(|(known, _)| *known == name) {
                Some((_, times)) => *times += 1,
                None => names.push((name, 1)),
            }
        }
        let mut parts: Vec<String> = Vec::new();
        if urgent > 0 {
            let mut part = format!("{urgent} urgent");
            if !urgent_from.is_empty() {
                part.push_str(&format!(" from {}", urgent_from.join(", ")));
            }
            parts.push(part);
        }
        if names.iter().any(|(name, _)| name != "other") {
            let who: Vec<String> = names
                .iter()
                .map(|(name, times)| match times {
                    1 => name.clone(),
                    times => format!("{name} \u{d7}{times}"),
                })
                .collect();
            parts.push(who.join(", "));
        }
        let mut text = format!("{PROMPT}: {count}");
        if !parts.is_empty() {
            text.push_str(&format!(" ({})", parts.join("; ")));
        }
        let ids: Vec<&str> = cover
            .ids
            .iter()
            .map(|id| id.strip_suffix(".md").unwrap_or(id))
            .collect();
        let with_ids = format!("{text} [{}]", ids.join(", "));
        let text = if with_ids.chars().count() <= LINE_LIMIT {
            with_ids
        } else {
            text
        };
        let instruction = if self.carry(session).is_empty() {
            INSTRUCTION
        } else {
            INSTRUCTION_CARRIED
        };
        format!("{text}{instruction}")
    }

    /// who a waiting message is from
    fn sender_of(&self, id: &str) -> Option<String> {
        let (inbox, _) = self.message(id)?;
        sender(id, inbox.address.as_deref())
    }

    /// a waiting message, as reported, and its inbox
    fn message(&self, id: &str) -> Option<(&Inbox, &Message)> {
        self.inboxes.iter().find_map(|inbox| {
            inbox
                .messages
                .iter()
                .find(|message| message.id == id)
                .map(|message| (inbox, message))
        })
    }

    /// the marks as they stand: every marked key, its reason and its count
    pub fn marks(&self) -> BTreeMap<Key, (Reason, usize)> {
        self.stages
            .iter()
            .filter_map(|(key, stage)| match stage {
                // a stopped agent's own mail, every id handled by its turn
                // and left in the inbox, needs nothing from anyone (015351)
                Stage::Marked(Reason::Stopped) if self.all_kept(key) => None,
                Stage::Marked(reason) => Some((
                    key.clone(),
                    (*reason, self.messages.get(key).map_or(0, BTreeSet::len)),
                )),
                Stage::Posted(_) | Stage::Held(_) => None,
            })
            .collect()
    }

    /// how many messages wait for a session: those posted to it, and those
    /// routed to its conversation in its microspace
    pub fn waiting_for(
        &self,
        session: &str,
        microspace: &str,
        conversation: Option<&str>,
    ) -> usize {
        let ids: BTreeSet<&String> = self
            .messages
            .iter()
            .filter(|(key, _)| {
                self.posted(key).is_some_and(|posted| posted == session)
                    || (key.microspace == microspace
                        && conversation.is_some_and(|conversation| {
                            self.stamp_of(key).as_deref()
                                == Some(conversations::stamp(conversation))
                        }))
            })
            .flat_map(|(_, ids)| ids)
            .collect();
        ids.len()
    }
}

/// the longest subject an `urgent-mail` line quotes, in characters
const URGENT_SUBJECT_MAX: usize = 80;

/// a subject as an `urgent-mail` line quotes it: on one line, and cut to
/// `URGENT_SUBJECT_MAX` characters with an ellipsis
fn short_subject(subject: &str) -> String {
    let flat = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= URGENT_SUBJECT_MAX {
        return flat;
    }
    let cut: String = flat.chars().take(URGENT_SUBJECT_MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

/// the most messages a nudge's log line names; the rest are counted
const NAMED_MAX: usize = 20;

/// what a nudge that went covered
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    /// each message it named, as `id (sender, priority)`, for the log
    pub named: Vec<String>,
    /// each one's class (`urgent`, `normal` or `low`), in the same order
    pub kinds: Vec<&'static str>,
    /// the urgent messages it named
    pub urgent: usize,
    /// the normal ones
    pub normal: usize,
    /// the low ones
    pub low: usize,
    /// how many of them it carried as `mail_ids`
    pub carried: usize,
    /// how long the oldest of them had waited, since the mover first
    /// reported it; none when none was reported (a test's)
    pub oldest: Option<Duration>,
}

impl Sent {
    /// the messages it named
    pub fn count(&self) -> usize {
        self.urgent + self.normal + self.low
    }

    /// the log's line for the nudge to `who`: how many of each kind, and
    /// how old the oldest, in whole seconds; how many it carried, if any
    pub fn line(&self, who: &str) -> String {
        let mut line = self.counts(who);
        if self.carried > 0 {
            line = format!("{line}; {} carried", self.carried);
        }
        if !self.named.is_empty() {
            let shown = self.named.iter().take(NAMED_MAX).cloned();
            line = format!("{line}: {}", shown.collect::<Vec<_>>().join("; "));
            if self.named.len() > NAMED_MAX {
                line = format!("{line}; and {} more", self.named.len() - NAMED_MAX);
            }
        }
        line
    }

    /// the log's `wake-held` event for the nudge to `who` (105113): how
    /// long the oldest message was held (ms; 0 when none was reported), how
    /// many were merged into the one wake, and each one's class
    pub fn wake_held_line(&self, who: &str) -> String {
        let wait = self.oldest.map_or(0, |age| age.as_millis());
        format!(
            "wake-held {who}: wait {wait} ms, {} mails merged, classes {}",
            self.count(),
            self.kinds.join(",")
        )
    }

    fn counts(&self, who: &str) -> String {
        let count = match self.count() {
            1 => "1 message".to_owned(),
            n => format!("{n} messages"),
        };
        let kinds = format!(
            "{} urgent, {} normal, {} low",
            self.urgent, self.normal, self.low
        );
        match self.oldest {
            Some(age) => format!(
                "mail nudge to {who}: {count} ({kinds}), the oldest {}s old",
                age.as_secs()
            ),
            None => format!("mail nudge to {who}: {count} ({kinds})"),
        }
    }
}

/// when the waiting mail came, and its kinds, as a nudge's wait needs them
struct Arrivals<'a> {
    /// when each id was first reported (`Mail::first_seen`; a low id's: its
    /// stamp, capped at the ceiling)
    seen: &'a BTreeMap<String, Instant>,
    /// the ids sent urgent
    urgent: &'a BTreeSet<String>,
    /// the ids sent low (none urgent)
    low: &'a BTreeSet<String>,
    /// the agent's own wait, for normal and low mail alike
    own: Option<Duration>,
}

/// what one session's nudges stand at
#[derive(Debug, Default)]
pub struct Nudge {
    /// messages that need no nudge: the turn nudged for them ended, or the
    /// agent read or archived them
    pub handled: BTreeSet<String>,
    /// when each handled id was first seen handled (the first plan after
    /// it was; mail a nudge named, that turn's end); with a `repeat`, one
    /// still waiting that long after is unhandled again (153228)
    handled_at: BTreeMap<String, Instant>,
    /// handled ids back from `handled` after a `repeat`, due a nudge until
    /// one names them
    back: BTreeSet<String>,
    /// messages a nudge has named, handled or not
    pub nudged: BTreeSet<String>,
    /// the nudge whose turn runs
    flight: Option<Flight>,
    /// when this looked first at each waiting id the mover never reported
    /// (`Arrivals::seen` has the rest), so that its wait runs from then
    looked: BTreeMap<String, Instant>,
    /// the nudges since mail last arrived
    retries: usize,
    /// when unhandled mail is nudged again
    retry_at: Option<Instant>,
    /// when to plan again: a settle window or a wait ends
    pub wake: Option<Instant>,
    /// the carried ids the last turn's end counted as handled, for
    /// `Mail::kept`
    counted: BTreeSet<String>,
    /// how each handled id was read (`reads`), for the outcome line
    routes: BTreeMap<String, Route>,
    /// a `mail-deliver` was asked: unhandled mail is due at once
    asked: bool,
    /// how the last nudged turn ended, until the hub logs it
    outcome: Option<Outcome>,
}

/// a nudge whose turn runs
#[derive(Debug, Default)]
struct Flight {
    ids: BTreeSet<String>,
    /// those it carried as `mail_ids`: MICA reads them into the turn, and
    /// archives them when it ends normally
    carried: BTreeSet<String>,
    /// the turn died (an error, an interrupt), or a read failed: why
    failed: Option<Why>,
    /// what the turn's usage reports add up to so far (162022)
    cost: Cost,
}

/// what a nudged turn cost: the sum of its `usage` events (162022); a
/// Claude Code agent sends one a turn, with the last call's cache figures
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cost {
    /// how many `usage` events came (not how many model calls)
    pub reports: u32,
    /// MICA's `input`, as its provider counts it
    pub input: i64,
    pub cache_read: i64,
    pub cache_written: i64,
    pub output: i64,
}

impl Cost {
    /// one `usage` event added; a field it lacks counts nothing
    fn add(&mut self, usage: &Value) {
        let field = |name: &str| usage.get(name).and_then(Value::as_i64).unwrap_or(0);
        self.reports += 1;
        self.input += field("input");
        self.cache_read += field("cache_read");
        self.cache_written += field("cache_created");
        self.output += field("output");
    }

    /// the log line's tail, none for a turn that reported no usage
    fn says(&self) -> Option<String> {
        (self.reports > 0).then(|| {
            let s = if self.reports == 1 { "" } else { "s" };
            format!(
                "cost: {} usage report{s}, {} input, {} cache read, {} cache written, {} output",
                self.reports, self.input, self.cache_read, self.cache_written, self.output
            )
        })
    }
}

/// why a nudge failed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// the turn died of an error
    Error,
    /// the turn was cut short
    Interrupt,
    /// a read of its mail failed (its call's result was not ok)
    ReadFailed,
    /// the turn ended normally with mail it named unread
    Unread,
}

impl Why {
    fn says(self) -> &'static str {
        match self {
            Why::Error => "an error",
            Why::Interrupt => "an interrupt",
            Why::ReadFailed => "a failed read",
            Why::Unread => "the turn ended with mail unread",
        }
    }
}

/// what became of one id a nudge named, by its turn's end
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// read by this route (none: handled before the turn); `kept`: still
    /// in the inbox, so it comes back after a `repeat` (153228)
    Read { route: Option<Route>, kept: bool },
    /// carried as `mail_ids`: MICA read it into the turn
    Carried,
    /// gone from the inbox (archived)
    Gone,
    /// not read
    Unread,
}

/// how a nudged turn ended (000032): one line of the hub's log
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// the ids the nudge named, each with what became of it
    pub ids: Vec<(String, Fate)>,
    /// why it failed; none: handled
    pub failed: Option<Why>,
    /// what the turn cost
    pub cost: Cost,
}

impl Outcome {
    /// the log's line for the nudge to `who`
    pub fn line(&self, who: &str) -> String {
        let result = match self.failed {
            None => "handled".to_owned(),
            Some(why) => format!("failed ({})", why.says()),
        };
        let ids: Vec<String> = self
            .ids
            .iter()
            .map(|(id, fate)| {
                let id = id.strip_suffix(".md").unwrap_or(id);
                match fate {
                    Fate::Read { route, kept } => {
                        let by = route.map_or(String::new(), |route| format!(" by {}", route.as_str()));
                        let kept = if *kept { ", kept" } else { "" };
                        format!("{id} read{by}{kept}")
                    }
                    Fate::Carried => format!("{id} carried"),
                    Fate::Gone => format!("{id} gone"),
                    Fate::Unread => format!("{id} unread"),
                }
            })
            .collect();
        let mut parts = ids;
        parts.extend(self.cost.says());
        format!("mail nudge to {who} {result}: {}", parts.join("; "))
    }
}

/// what a nudge is for
#[derive(Debug, PartialEq, Eq)]
struct Cover {
    ids: Vec<String>,
    /// how many of them it hasn't named before
    fresh: usize,
}

impl Nudge {
    /// a `usage` event of the agent: its request is part of the nudged
    /// turn's cost, if a nudge's turn runs
    pub fn spent(&mut self, usage: &Value) {
        if let Some(flight) = &mut self.flight {
            flight.cost.add(usage);
        }
    }

    /// the turn nudged for dies of an error
    pub fn failed(&mut self) {
        self.failed_by(Why::Error);
    }

    /// the turn nudged for is cut short, dies, or a read of its mail
    /// fails: the first cause is kept
    pub fn failed_by(&mut self, why: Why) {
        if let Some(flight) = &mut self.flight {
            flight.failed.get_or_insert(why);
        }
    }

    /// what to nudge about now, if anything; sets `wake` when it is later,
    /// or when kept mail comes back
    fn step(
        &mut self,
        waiting: &BTreeSet<String>,
        idle: bool,
        now: Instant,
        timing: &Timing,
        arrivals: &Arrivals,
    ) -> Option<Cover> {
        let cover = self.step_now(waiting, idle, now, timing, arrivals);
        if let Some(back) = self.comes_back_at(timing) {
            self.wake = Some(self.wake.map_or(back, |wake| wake.min(back)));
        }
        cover
    }

    /// `step`, but kept mail's `wake`
    fn step_now(
        &mut self,
        waiting: &BTreeSet<String>,
        idle: bool,
        now: Instant,
        timing: &Timing,
        arrivals: &Arrivals,
    ) -> Option<Cover> {
        self.wake = None;
        if idle {
            self.judge(waiting, now, timing);
        }
        // only mail that still waits is remembered: the same id again is new
        self.handled.retain(|id| waiting.contains(id));
        // a route stays while its turn runs, for the outcome, if gone
        let flight = self.flight.as_ref();
        self.routes
            .retain(|id, _| waiting.contains(id) || flight.is_some_and(|flight| flight.ids.contains(id)));
        self.back.retain(|id| waiting.contains(id));
        self.keep_coming_back(now, timing);
        self.nudged.retain(|id| waiting.contains(id));
        self.looked.retain(|id, _| waiting.contains(id));
        for id in waiting.iter().filter(|id| !arrivals.seen.contains_key(*id)) {
            self.looked.entry(id.clone()).or_insert(now);
        }
        let pending: Vec<&String> = waiting
            .iter()
            .filter(|id| !self.handled.contains(*id))
            .collect();
        if pending.is_empty() {
            self.retry_at = None;
            self.retries = 0;
            self.asked = false;
            return None;
        }
        let fresh: Vec<&String> = pending
            .iter()
            .filter(|id| !self.nudged.contains(**id))
            .copied()
            .collect();
        // low mail alone is never due on its own (075434), except at its
        // ceiling or a `mail-deliver`: kept mail coming back waits too
        let low_only = pending.iter().all(|id| arrivals.low.contains(*id));
        // a `mail-deliver` (000032) is due at once, as urgent mail is
        let due = if self.asked
            || fresh.iter().any(|id| arrivals.urgent.contains(*id))
            || pending.iter().any(|id| {
                self.back.contains(*id)
                    && (!low_only
                        || arrivals
                            .seen
                            .get(*id)
                            .is_some_and(|first| now >= *first + timing.low_max))
            })
        {
            true
        } else if let Some(at) = self.fresh_due(&fresh, now, timing, arrivals) {
            self.due(at, now)
        } else if idle && self.flight.is_none() {
            self.retry_at.is_some_and(|at| self.due(at, now))
        } else {
            false
        };
        let ids: Vec<String> = pending
            .into_iter()
            .filter(|id| {
                !self
                    .flight
                    .as_ref()
                    .is_some_and(|flight| flight.ids.contains(*id))
            })
            .cloned()
            .collect();
        let fresh = fresh.len();
        (due && !ids.is_empty()).then_some(Cover { ids, fresh })
    }

    /// kept mail (153228): each handled id is timed from when it is first
    /// seen handled; with a `repeat`, one handled that long is unhandled
    /// and `back`, due a nudge at once (busy or not, as fresh mail); the
    /// next handled id's time is the `wake`, unless a sooner one is set
    fn keep_coming_back(&mut self, now: Instant, timing: &Timing) {
        let handled = &self.handled;
        self.handled_at.retain(|id, _| handled.contains(id));
        if timing.repeat.is_zero() {
            return;
        }
        for id in &self.handled {
            self.handled_at.entry(id.clone()).or_insert(now);
        }
        // mail a running turn was nudged for waits for that turn's end
        let back: Vec<String> = self
            .handled_at
            .iter()
            .filter(|(id, at)| now >= **at + timing.repeat && !self.flying(id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in back {
            self.handled.remove(&id);
            self.handled_at.remove(&id);
            self.back.insert(id);
        }
    }

    /// when the next handled id comes back, if one will (`keep_coming_back`);
    /// mail a running turn was nudged for is not timed till that turn ends
    /// (`judge` restamps it), so its time, perhaps past, is never the wake
    fn comes_back_at(&self, timing: &Timing) -> Option<Instant> {
        if timing.repeat.is_zero() {
            return None;
        }
        self.handled_at
            .iter()
            .filter(|(id, _)| !self.flying(id))
            .map(|(_, at)| *at + timing.repeat)
            .min()
    }

    /// whether the nudge whose turn runs named `id`
    fn flying(&self, id: &str) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|flight| flight.ids.contains(id))
    }

    /// when the fresh mail (none urgent) is due, if there is any: the
    /// sooner of its normal and its low
    /// - **normal:** the oldest is `settle` old (or the agent's own wait)
    /// - **low:** the oldest is `low_max` old (the ceiling); with the
    ///   agent's own wait, the oldest is that old, as normal mail
    fn fresh_due(
        &self,
        fresh: &[&String],
        now: Instant,
        timing: &Timing,
        arrivals: &Arrivals,
    ) -> Option<Instant> {
        let came = |id: &String| {
            arrivals
                .seen
                .get(id)
                .or_else(|| self.looked.get(id))
                .copied()
                .unwrap_or(now)
        };
        let (low, normal): (Vec<&String>, Vec<&String>) =
            fresh.iter().copied().partition(|id| arrivals.low.contains(*id));
        let oldest = |ids: &[&String]| ids.iter().map(|id| came(id)).min();
        let normal_at = oldest(&normal).map(|at| at + arrivals.own.unwrap_or(timing.settle));
        let low_at = oldest(&low).map(|first| first + arrivals.own.unwrap_or(timing.low_max));
        normal_at.into_iter().chain(low_at).min()
    }

    /// whether `at` has come; if not, it is when to plan again
    fn due(&mut self, at: Instant, now: Instant) -> bool {
        if now >= at {
            return true;
        }
        self.wake = Some(at);
        false
    }

    /// the agent is at its `prompt`: the turn a nudge started has ended. It
    /// is done only if every message it named is handled (read, replied to,
    /// archived or kept) or gone; a turn that ended any other way, an error, an
    /// interrupt or a normal end with the mail untouched, is a failed nudge
    fn judge(&mut self, waiting: &BTreeSet<String>, now: Instant, timing: &Timing) {
        let Some(flight) = self.flight.take() else {
            return;
        };
        self.outcome = Some(self.outcome_of(&flight, waiting));
        // the next nudge's reads are its own
        for id in &flight.ids {
            self.routes.remove(id);
        }
        if flight.failed.is_none() && !flight.carried.is_empty() {
            // MICA read the carried mail into the turn: handled; the rest
            // is nudged again at once, for the next lot
            // handled again: each `repeat` starts afresh, from now
            for id in &flight.ids {
                self.handled_at.remove(id);
            }
            self.handled.extend(flight.carried.iter().cloned());
            self.counted.extend(flight.carried);
            self.retries = 0;
            self.retry_at = Some(now);
            return;
        }
        let done = flight.failed.is_none()
            && flight
                .ids
                .iter()
                .all(|id| self.handled.contains(id) || !waiting.contains(id));
        if done {
            for id in &flight.ids {
                self.handled_at.remove(id);
            }
            self.handled.extend(flight.ids);
            self.retries = 0;
            self.retry_at = None;
        } else {
            // the same wait again, from now
            self.retry_at = self
                .retries
                .checked_sub(1)
                .and_then(|step| Self::wait(step, timing))
                .map(|wait| now + wait);
        }
    }

    /// what became of each id `flight` named, as its turn ends (000032)
    fn outcome_of(&self, flight: &Flight, waiting: &BTreeSet<String>) -> Outcome {
        let carrying = flight.failed.is_none() && !flight.carried.is_empty();
        let ids: Vec<(String, Fate)> = flight
            .ids
            .iter()
            .map(|id| {
                let kept = waiting.contains(id);
                let fate = if carrying && flight.carried.contains(id) {
                    Fate::Carried
                } else if let Some(route) = self.routes.get(id) {
                    Fate::Read { route: Some(*route), kept }
                } else if !kept {
                    Fate::Gone
                } else if self.handled.contains(id) {
                    Fate::Read { route: None, kept }
                } else {
                    Fate::Unread
                };
                (id.clone(), fate)
            })
            .collect();
        // a carried turn reads the rest in the next lot: not a failure
        let unread = !carrying && ids.iter().any(|(_, fate)| *fate == Fate::Unread);
        let failed = flight.failed.or(unread.then_some(Why::Unread));
        Outcome { ids, failed, cost: flight.cost }
    }

    /// the wait for the nudge after `step` failed ones: the backoff's, then
    /// the repeat, if there is one
    fn wait(step: usize, timing: &Timing) -> Option<Duration> {
        timing
            .backoff
            .get(step)
            .copied()
            .or_else(|| (!timing.repeat.is_zero()).then_some(timing.repeat))
    }

    /// the nudge went for the mail that is unhandled, carrying `carried`:
    /// its ids
    fn sent(
        &mut self,
        waiting: &BTreeSet<String>,
        carried: &[String],
        now: Instant,
        timing: &Timing,
    ) -> BTreeSet<String> {
        let ids: BTreeSet<String> = waiting
            .iter()
            .filter(|id| !self.handled.contains(*id))
            .cloned()
            .collect();
        if ids.iter().any(|id| !self.nudged.contains(id)) {
            self.retries = 0;
        }
        // kept mail back: named now, so due no more on that account
        self.back.retain(|id| !ids.contains(id));
        self.nudged.extend(ids.iter().cloned());
        self.flight = Some(Flight {
            carried: carried
                .iter()
                .filter(|id| ids.contains(*id))
                .cloned()
                .collect(),
            ids: ids.clone(),
            failed: None,
            cost: Cost::default(),
        });
        self.asked = false;
        self.retry_at = Self::wait(self.retries, timing).map(|wait| now + wait);
        self.retries += 1;
        ids
    }
}

/// what a recipient change reports, once done
pub type RecipientDone = Box<dyn FnOnce(Result<(), String>) + Send>;

/// a change to a microbox's recipient (fx-macromail 0.6: a nomination
/// sticks; otherwise the recipient follows the human)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// an automatic move: changes nothing while a live conversation is
    /// nominated (`--follow`)
    Follow,
    /// The human nominates it: it stays the recipient until another is
    /// nominated, his Stop of its session included (`--set`)
    Nominate,
}

impl Change {
    pub fn flag(self) -> &'static str {
        match self {
            Change::Follow => "--follow",
            Change::Nominate => "--set",
        }
    }
}

/// what each message's move to the microbox's `archive/` came to, by id
pub type MailArchived = Vec<(String, Result<(), String>)>;

/// called with `MailArchived` once every message has been tried
pub type MailArchivedDone = Box<dyn FnOnce(MailArchived) + Send>;

/// changes a microbox's recipient, and archives its messages:
/// `fx-macromail` owns the files, so the harness runs it (a seam, for the
/// tests)
pub trait Recipients: Send {
    /// make the change for `conversation` in the microbox in `microspace`,
    /// then call `done`; one at a time, in order
    fn change(
        &mut self,
        microspace: &Path,
        change: Change,
        conversation: &str,
        done: RecipientDone,
    );

    /// move the messages `ids` of the microbox in `microspace` to its
    /// `archive/`, each in turn, then call `done`; in order with the
    /// changes
    fn archive_mail(&mut self, microspace: &Path, ids: Vec<String>, done: MailArchivedDone);
}

/// one `fx-macromail` run, or a run of them, for the jobs' thread
enum Job {
    Change(PathBuf, Change, String, RecipientDone),
    Archive(PathBuf, Vec<String>, MailArchivedDone),
}

/// `fx-macromail recipient --microbox DIR --follow|--set ID` and
/// `fx-macromail archive --microbox DIR --force --message ID`, run on a
/// thread of its own, one after another
pub struct CommandRecipients {
    program: String,
    jobs: Option<Sender<Job>>,
}

impl CommandRecipients {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            jobs: None,
        }
    }
}

impl CommandRecipients {
    /// queue a job, starting the thread at the first
    fn queue(&mut self, job: Job) {
        let program = self.program.clone();
        let jobs = self.jobs.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            thread::spawn(move || {
                for job in rx {
                    match job {
                        Job::Change(dir, change, conversation, done) => {
                            done(run_recipient(&program, &dir, change, &conversation));
                        }
                        Job::Archive(dir, ids, done) => done(
                            ids.into_iter()
                                .map(|id| {
                                    let result = run_archive(&program, &dir, &id, ARCHIVE_TIMEOUT);
                                    (id, result)
                                })
                                .collect(),
                        ),
                    }
                }
            });
            tx
        });
        let _ = jobs.send(job);
    }
}

impl Recipients for CommandRecipients {
    fn change(
        &mut self,
        microspace: &Path,
        change: Change,
        conversation: &str,
        done: RecipientDone,
    ) {
        self.queue(Job::Change(
            microspace.to_owned(),
            change,
            conversation.into(),
            done,
        ));
    }

    fn archive_mail(&mut self, microspace: &Path, ids: Vec<String>, done: MailArchivedDone) {
        self.queue(Job::Archive(microspace.to_owned(), ids, done));
    }
}

/// how long one `archive` command may take before it is killed (as MICA's
/// own archive)
pub const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(30);

/// one `archive` command, `--force`d: the harness is no agent, and the
/// caller passes only the archived agent's own mail; killed, and a
/// failure, after `timeout`
pub fn run_archive(program: &str, dir: &Path, id: &str, timeout: Duration) -> Result<(), String> {
    let microbox = dir.to_string_lossy();
    let args = ["archive", "--microbox", &microbox, "--force", "--message", id];
    match captured(program, &args, dir, timeout) {
        Ok(ran) if ran.code == Some(0) => Ok(()),
        Ok(ran) => Err(format!("{program} archive {id} failed ({}): {}", ran.status, ran.stderr)),
        Err(Failed::Spawn(err)) => Err(format!("can't run {program}: {err}")),
        Err(Failed::Timeout) => Err(format!("{program} archive {id} took over {timeout:?}, killed")),
        Err(Failed::Wait(err)) => Err(format!("{program} archive {id}: {err}")),
    }
}

/// one `recipient` command; exit 0 is success, a "nothing changed" note on
/// stderr included (a follow while a nomination is in force)
pub fn run_recipient(
    program: &str,
    dir: &Path,
    change: Change,
    conversation: &str,
) -> Result<(), String> {
    let flag = change.flag();
    let output = Command::new(program)
        .arg("recipient")
        .arg("--microbox")
        .arg(dir)
        .arg(flag)
        .arg(conversation)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("can't run {program}: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} recipient {flag} {conversation} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests;
