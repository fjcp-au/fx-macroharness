//! The harness's own wire (docs/protocol.md): JSON lines between the harness
//! and its clients. Requests come in, replies and session events go out. A
//! session kind's own traffic rides inside `payload`, untouched: the
//! harness relays it and never re-encodes it, so a newer instance's lines
//! pass through whole.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use macroharness_push::Environment;

/// the protocol's version, announced by `hello`: bumped only for a breaking
/// change (additions never bump it)
pub const PROTOCOL: u32 = 1;

/// a session's id: harness-assigned, `s1`, `s2`, ..., never reused within
/// one harness's life
pub type SessionId = String;

fn root_path() -> String {
    microprotocol_util::workdir::ROOT.into()
}

/// a client's pacing change, refused at decode unless it is one known form
fn strict<'de, D>(deserializer: D) -> Result<microprotocol::pacing::Change, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let change = microprotocol::pacing::Change::deserialize(deserializer)?;
    change.check().map_err(serde::de::Error::custom)?;
    Ok(change)
}

/// one client request, a JSON line in (`type`-tagged, kebab-case). `req` is
/// the client's own correlation token, echoed on the reply; optional
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Request {
    /// every session, of every kind
    List {
        #[serde(default)]
        req: Option<String>,
    },
    /// a new session of `kind` at `location`; the requester is its first watcher
    Start {
        #[serde(default)]
        req: Option<String>,
        kind: String,
        location: String,
        /// the kind's own start options
        #[serde(default)]
        payload: Value,
        /// The human confirmed the start of an agent another stopped: its stop
        /// lifts (101150)
        #[serde(default)]
        lift_stop: bool,
    },
    /// the queue tool starts an agent that runs with no watcher, as an
    /// agent's `start-agent` does (the same guards, held task and record);
    /// from a client on this Mac's loopback only; answered `agent-started`
    /// or `start-refused`, once the agent is up or has failed to be
    QueueStart {
        #[serde(default)]
        req: Option<String>,
        /// the microspace (a mail code or a path): required
        #[serde(default)]
        microspace: Option<String>,
        name: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        role: microprotocol::agents::Role,
        /// the new agent's first message
        #[serde(default)]
        task: String,
        #[serde(default)]
        tier: Option<String>,
        #[serde(default)]
        home: Option<String>,
    },
    /// become a watcher of a session
    Attach {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
    },
    /// stop watching a session; the last watcher leaving ends it
    Detach {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
    },
    /// end a session for every watcher
    Stop {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
    },
    /// the kind's own input, from a watcher
    Input {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        payload: Value,
    },
    /// a line for an agent's next `prompt` gate, from a watcher (the agent
    /// busy): on its on-idle queue, ahead of mail
    Queue {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        text: String,
        /// add the text to the last queued watcher line instead (keeping
        /// its id), if it isn't a `$` line; else a new entry, as without
        #[serde(default)]
        append: bool,
        /// the rest of the line, as a watcher would send it (`shell`,
        /// `editor_context`, anything else): kept and sent as it came, less
        /// `origin` and `by`, which the harness alone sets
        #[serde(flatten)]
        rest: serde_json::Map<String, Value>,
    },
    /// take back a watcher's queued line, by its id
    Unqueue {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        id: String,
    },
    /// set or clear a terminal's paused label, from any client (no attach):
    /// a label only, nothing reaches the shell; the harness clears it when
    /// the shell works again
    Label {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        paused: bool,
    },
    /// pause an agent session idle at its prompt, from any client (no
    /// attach): the harness sends MICA blank Enters until it is `away`
    Pause {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
    },
    /// unpause an agent session paused at its prompt, from any client (no
    /// attach): the harness sends MICA `{"type":"unpause"}` (a MICA whose
    /// `hello` names `unpause`); it also stops a pause going
    Unpause {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        /// The human confirmed the wake: a stop on the agent lifts (101150)
        #[serde(default)]
        lift_stop: bool,
    },
    /// restart an agent whatever it is doing, from any client: a file
    /// session's MICA is taken down and a new one started on its
    /// conversation; a folder session's is ended and a new session takes
    /// its place (`replaced_by`)
    RestartAgent {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        /// The human confirmed the restart: a stop on the agent lifts (101150)
        #[serde(default)]
        lift_stop: bool,
    },
    /// stop an agent whatever it is doing, from any client: a file
    /// session's MICA goes to sleep (its view stays); a folder session ends
    StopAgent {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
    },
    /// declare, end, ask after or let go of a Red Alert (090533), from any
    /// client; answered by `red-alert-answer`
    RedAlert {
        #[serde(default)]
        req: Option<String>,
        action: RedAlertAction,
        /// the topic, for `declare`
        #[serde(default)]
        topic: String,
    },
    /// stop a declared process, from a local client only: SIGTERM to its
    /// group, SIGKILL after the grace; its row says `stopped`, and it stays
    /// so until `process-start`; no reply but the `processes` broadcast,
    /// an `error` when no such process
    ProcessStop {
        #[serde(default)]
        req: Option<String>,
        /// the row's `microspace`
        microspace: String,
        /// the row's `name`
        name: String,
    },
    /// start a declared process a client stopped, from a local client only
    ProcessStart {
        #[serde(default)]
        req: Option<String>,
        microspace: String,
        name: String,
    },
    /// nominate a conversation as its microspace's mail recipient: it
    /// sticks until another is nominated, or the human stops its session
    Nominate {
        #[serde(default)]
        req: Option<String>,
        /// the microspace
        location: String,
        /// its conversation, as `/switch-convo` names one: the full
        /// directory name, or one with the same stamp
        conversation: String,
    },
    /// link an orphaned file conversation to a file (fx-microprotocol's
    /// `file_session::Relink`): refused when the file has a conversation
    /// already, unless `replace`, which orphans that one
    Relink {
        #[serde(default)]
        req: Option<String>,
        /// the orphan: its stamp, or its full directory name
        conversation: String,
        /// its microspace
        location: String,
        /// the file, relative to the microspace's root; for a folder
        /// conversation, a folder (its working directory, with no `replace`)
        path: String,
        #[serde(default)]
        replace: bool,
    },
    /// scan a microspace for its agent packages now (fx-microprotocol's
    /// `packages::Rescan`): answered `rescanned`, then its refreshed
    /// `conversations`
    Rescan {
        #[serde(default)]
        req: Option<String>,
        /// the microspace
        location: String,
    },
    /// the package at `path` (from the microspace's root) is a copy: give it
    /// a new identity (fx-microprotocol's `packages::NewAgentFromCopy`);
    /// answered `new-agent-made`, or refused `held-elsewhere` or `not-found`
    NewAgentFromCopy {
        #[serde(default)]
        req: Option<String>,
        /// the microspace
        location: String,
        /// the copied package, from the microspace's root
        path: String,
    },
    /// attach the agent with stamp `agent` to the file at `path` (from the
    /// microspace's root): its package is renamed `<file>.agent` beside the
    /// file (fx-microprotocol's `packages::AttachAgent`); answered
    /// `agent-attached`, or refused with an `AttachReason`
    AttachAgent {
        #[serde(default)]
        req: Option<String>,
        /// the microspace
        location: String,
        /// the agent's stamp
        agent: String,
        /// the file, from the microspace's root
        path: String,
    },
    /// detach the agent with stamp `agent` from its file: its package is
    /// renamed `untitled` in the same folder (fx-microprotocol's
    /// `packages::DetachAgent`); answered `agent-detached`, or refused
    DetachAgent {
        #[serde(default)]
        req: Option<String>,
        /// the microspace
        location: String,
        /// the agent's stamp
        agent: String,
    },
    /// change the pacing (fx-microprotocol's `docs/pacing.md`): one of
    /// `policy`, `override` with `for`, or `back: true`; strict (a form
    /// with a name this build doesn't know is refused at decode), with no
    /// `req` and no answer but the new `pacing` event to every client
    PacingSet {
        #[serde(flatten, deserialize_with = "strict")]
        change: microprotocol::pacing::Change,
    },
    /// mark `agent` (`CODE/NAME`) to stop after its turn
    /// (fx-microprotocol's `agents::StopAfterTurn`): no `req` and no
    /// answer; the agent's summaries show the mark
    StopAfterTurn {
        /// the agent, `CODE/NAME`
        agent: String,
    },
    /// lift `agent`'s stop (fx-microprotocol's `agents::CarryOn`): no
    /// `req` and no answer, as `stop-after-turn`
    CarryOn {
        /// the agent, `CODE/NAME`
        agent: String,
    },
    /// switch agents to their microspace's emergency provider (`agents`,
    /// each `CODE/NAME`, or `all`), as the human asks from a front end; no `req`
    /// and no answer: the agents' summaries and listings show the switch
    EmergencyOn {
        #[serde(flatten)]
        scope: microprotocol::emergency_provider::Scope,
    },
    /// as `emergency-on`, switching them back
    EmergencyOff {
        #[serde(flatten)]
        scope: microprotocol::emergency_provider::Scope,
    },
    /// cancel one of an agent's reminders (fx-microprotocol's
    /// `scheduled_prompt::ReminderCancel`): no `req`; the only answer is
    /// the microspace's `scheduled-prompts` again
    ReminderCancel {
        /// the microspace's location
        microspace: String,
        /// the agent's stamp
        stamp: String,
        /// the reminder's id
        id: String,
    },
    /// compact the agents before a quit or restart that loads a new prompt prefix
    /// (fx-microprotocol's `cold::PrepareColdRequest`, 133819): no fields of its own; a `req` a
    /// client adds is read and ignored; answered with `prepare-cold-progress` frames and one
    /// `prepare-cold-answer`
    PrepareCold,
    /// switch one of an agent's reminders off or on (fx-microprotocol's
    /// `scheduled_prompt::ReminderEnable`): no `req`; the only answer is
    /// the microspace's `scheduled-prompts` again
    ReminderEnable {
        /// the microspace's location
        microspace: String,
        /// the agent's stamp
        stamp: String,
        /// the reminder's id
        id: String,
        /// on (`true`) or off
        enabled: bool,
    },
    /// run the re-pairing ladder now on a conversation whose file or folder
    /// has gone (fx-microprotocol's `repair::Repair`, "Look Again"): the
    /// answer is `relinked`, or an `error` with a `repair` reason
    Repair {
        #[serde(default)]
        req: Option<String>,
        /// the conversation: its stamp, or its full directory name
        conversation: String,
        /// its microspace
        location: String,
    },
    /// make a folder of the macrospace a microspace, with its microbox, from
    /// any client: `address` is the microbox's (default: the folder's name,
    /// as fx-macromail makes one of it)
    MakeMicrospace {
        #[serde(default)]
        req: Option<String>,
        location: String,
        #[serde(default)]
        address: Option<String>,
    },
    /// a folder's subfolders, each marked whether `make-microspace` would
    /// take it, from any client (a phone browsing for one): `location`
    /// absent or `""` is the root
    ListFolders {
        #[serde(default)]
        req: Option<String>,
        #[serde(default)]
        location: String,
    },
    /// make a scratch microspace and start an agent session on it, the
    /// requester its first watcher (fx-microprotocol's `scratch::ScratchNew`)
    ScratchNew {
        #[serde(default)]
        req: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
    /// make a new, empty scratch note in the shared scratch microspace's
    /// `notes/` (fx-microprotocol's `scratch::new_note`) and open an editor
    /// session on it, the requester its first watcher
    ScratchNoteNew {
        #[serde(default)]
        req: Option<String>,
    },
    /// stop this harness's session on a conversation, if it runs one, then
    /// delete the conversation (MICA's `--delete-convo`): answered with
    /// `conversation-removed`
    DeleteConversation {
        #[serde(default)]
        req: Option<String>,
        location: String,
        conversation: String,
    },
    /// archive an inactive agent (MICA's `--archive-agent`, by `human`):
    /// answered with `conversation-archived`, or an `error` (one running
    /// here, one another harness runs, a copy, MICA's own refusals)
    ArchiveConversation {
        #[serde(default)]
        req: Option<String>,
        location: String,
        /// what `delete-conversation` takes
        conversation: String,
    },
    /// rename a conversation (its name and slug, never its stamp): a live
    /// one by its MICA (`rename-agent`), an inactive one by MICA's
    /// `--rename-agent`; answered with `conversation-renamed`, or an `error`
    /// with MICA's text
    RenameConversation {
        #[serde(default)]
        req: Option<String>,
        location: String,
        /// its stamp or its directory name
        conversation: String,
        name: String,
    },
    /// liveness: answered with `pong`
    Ping {
        #[serde(default)]
        req: Option<String>,
    },
    /// send this client `output-ticks` from now on, for as long as its id
    /// lasts (a resumed stream included): answered `watching-output-ticks`
    WatchOutputTicks {
        #[serde(default)]
        req: Option<String>,
    },
    /// every microspace under the root (a walk, done on each request)
    Microspaces {
        #[serde(default)]
        req: Option<String>,
    },
    /// a folder's entries (fx-microprotocol's `docs/browse.md`): `microspace`
    /// is the base, `path` the folder below it
    ListDir {
        #[serde(default)]
        req: Option<String>,
        microspace: String,
        #[serde(default = "root_path")]
        path: String,
        #[serde(default)]
        dot_files: bool,
    },
    /// a page of an asleep conversation's current segment, newest page
    /// first (`docs/browse.md`)
    ConversationHistory {
        #[serde(default)]
        req: Option<String>,
        conversation: String,
        #[serde(default)]
        microspace: Option<String>,
        #[serde(default)]
        before: Option<String>,
        #[serde(default)]
        limit: u64,
    },
    /// a microspace's conversations, or with no `location` every
    /// microspace's (read from disk on each request)
    Conversations {
        #[serde(default)]
        req: Option<String>,
        #[serde(default)]
        location: Option<String>,
    },
    /// turn the network listener on (macroscope only), on `port` or, with
    /// none, a free one; remote clients must present `token`
    Share {
        #[serde(default)]
        req: Option<String>,
        #[serde(default)]
        port: Option<u16>,
        token: String,
        /// (mitp 6.14.0) the device whose `place` reports are taken (its
        /// `identifierForVendor`), as the Mac's window keeps it, so a
        /// restarted harness knows it; none: no source
        #[serde(default)]
        place_source: Option<String>,
    },
    /// (mitp 6.14.0) where the human is, from a remote client's device
    /// (`place` null: the device stopped sharing); taken only from the
    /// device that is the source (`place_source`), replied `place-set`
    Place {
        #[serde(default)]
        req: Option<String>,
        /// the device's id (`identifierForVendor`)
        device: String,
        /// its model's name, for the Mac's question and the audit entries
        #[serde(default)]
        device_name: Option<String>,
        #[serde(default)]
        place: Option<microprotocol::place::Place>,
    },
    /// (mitp 6.14.0) the local client sets the place's source, or clears
    /// it (`device` null), which withdraws the place as `off`; replied
    /// with a `place-source` echo
    PlaceSource {
        #[serde(default)]
        req: Option<String>,
        #[serde(default)]
        device: Option<String>,
    },
    /// turn the network listener off (macroscope only), dropping every
    /// remote client
    Unshare {
        #[serde(default)]
        req: Option<String>,
    },
    /// (mitp 8.10.0) the stdio client only: the access token of the OAuth
    /// MCP server `key` (its canonical URL), or none, `state` saying why;
    /// kept as the latest for `key`, and passed as `mcp_token` to every
    /// agent that asked for it. No reply; never logged
    McpToken {
        #[serde(default)]
        req: Option<String>,
        key: String,
        #[serde(default)]
        authorization: Option<microprotocol::mcp::Secret>,
        state: microprotocol::ui_events::McpTokenState,
    },
    /// list one more folder (an anonymous harness, macroscope only): an
    /// absolute path to an existing directory
    AddFolder {
        #[serde(default)]
        req: Option<String>,
        path: String,
    },
    /// take a listed folder off the list (an anonymous harness, macroscope
    /// only), refused while sessions run there
    RemoveFolder {
        #[serde(default)]
        req: Option<String>,
        location: String,
    },
    /// a phone's APNs device token (hex), and which APNs it is for: the
    /// harness pushes to it from now on, across restarts
    PushRegister {
        #[serde(default)]
        req: Option<String>,
        token: String,
        environment: Environment,
        /// what the phone's app handles: `ended-alert` (an ask's end as a
        /// quiet alert, not a background push)
        #[serde(default)]
        features: Vec<String>,
    },
    /// the phone forgets this harness: no more pushes to its token
    PushUnregister {
        #[serde(default)]
        req: Option<String>,
        token: String,
    },
    /// the session this client has on screen now; none: none (the app in
    /// the background, the window not focused)
    Focus {
        #[serde(default)]
        req: Option<String>,
        #[serde(default)]
        session: Option<SessionId>,
    },
    /// approve or deny an agent's approval by its ask's id (a push's `ask`),
    /// attached or not: refused unless it is the session's open approval.
    /// With `choice` (an id of the approval's `choices`, mitp 6.6.0: the
    /// cold-resume gate's `compact`, say), that choice is the answer, and
    /// `decision` is ignored
    Decide {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        ask: String,
        decision: Decision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice: Option<String>,
    },
    /// dismiss an ask's notification everywhere, by its ask's id (a push's
    /// `ask`; `held` for Macromail's): the ask still waits, but its banners
    /// go and it leaves the badge; refused unless it is the session's open ask
    Dismiss {
        #[serde(default)]
        req: Option<String>,
        session: SessionId,
        ask: String,
    },
    // --- the tree's levels (`nav::FEATURE_LEVELS`, 133156)
    /// rows this client shows open, added to its open set: answered with one
    /// `nav-level` per key, to this client
    NavOpen {
        #[serde(default)]
        req: Option<String>,
        keys: Vec<String>,
    },
    /// rows this client closed, taken off its open set; no answer
    NavClose {
        #[serde(default)]
        req: Option<String>,
        keys: Vec<String>,
    },
    /// whether this client shows hidden files (`false` until it says); a
    /// change re-sends each of its open levels
    NavHidden {
        #[serde(default)]
        req: Option<String>,
        show: bool,
    },
}

/// a `decide`'s answer
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    Approve,
    Deny,
    /// approve, and take the read pass the approval offered (its
    /// `read_pass_host`): refused for an approval that offered none
    ReadPass,
    /// approve, and open MICA's five-minute pass; at a gate that opens no
    /// pass (a read pass offered, a Chrome tool's, a pacing change's, a
    /// toolbox's gated line) it approves that call alone, as `approve`
    FiveMinutes,
}

impl Decision {
    /// the answer MICA is sent for it (`y`, `n`, `r` or `5`)
    pub fn answer(self) -> &'static str {
        match self {
            Self::Approve => "y",
            Self::Deny => "n",
            Self::ReadPass => "r",
            Self::FiveMinutes => "5",
        }
    }
}

/// whether an agent was running when `restart-agent` or `stop-agent` came
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentWas {
    /// MICA ran, and is being taken down
    Awake,
    /// none ran (a file's agent asleep): nothing to take down
    Asleep,
}

/// why a session ended
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndReason {
    /// a client sent `stop`
    Stopped,
    /// the instance (MICA) exited by itself
    Exited,
    /// its last watcher detached, or was dropped after the grace period
    LastWatcherLeft,
    /// the harness is stopping (its stdin closed)
    Shutdown,
    /// MICA deleted its current conversation (`conversation-deleted`), and
    /// exits: a client drops the session, with nothing to restart
    ConversationDeleted,
    /// MICA asked to be restarted (`restart-requested`) and exits: the
    /// harness relaunches it, and `replaced_by` names the new session
    Restarting,
    /// MICA asked to switch to another agent (`switch-requested`) and
    /// exits: the harness starts that agent in a new session, and
    /// `replaced_by` names it, as for `restarting`
    Switching,
    /// the harness ended an agent another agent started after it sat idle
    /// for `end-idle-after-minutes`: a client treats it as an end the
    /// harness made
    Idle,
}

/// why mail couldn't be posted
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MailReason {
    /// a MICA outside this harness holds the conversation
    HeldElsewhere,
    /// a watcher stopped its session (before the mail, or with it unread)
    Stopped,
    /// no agent session would start for it
    NoAgent,
}

/// one session, as `sessions` lists it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session: SessionId,
    pub kind: String,
    pub location: String,
    pub watchers: usize,
    /// the instance's process id, for diagnostics
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// what the session is doing, as its kind tells it (docs/protocol.md)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<Value>,
}

/// the Mac the harness runs on, as `hello` names it; each field only when
/// it could be read
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    /// stable for the Mac, and the same for every harness on it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// its computer name, for display
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// a conversation's file, as `conversations` lists it: a plain string for an
/// agent in a package, the old `{kind, path, ...}` object for one still in
/// the old agent store (fx-microprotocol `docs/agent-packages.md`, "The
/// session summary"); a reader takes both
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConversationAbout {
    /// a package's file: its name beside the package (`notes.md`)
    Package(String),
    /// an old-store conversation's `about`
    Old(microprotocol::file_session::About),
}

/// one conversation, as `conversations` lists it
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationInfo {
    /// its microspace, as a session's location
    pub location: String,
    /// its directory's name (`<stamp>[-<slug>]`)
    pub id: String,
    /// the stamp, its identity across renames
    pub stamp: String,
    /// the agent's display name (st-maha-1): its name, else a file agent's
    /// file, else its package's folder name, else MICA's short ID
    pub short: String,
    /// its name, when it has one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    /// when a session last worked on it, as epoch seconds
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active: Option<i64>,
    /// when the human last spoke to it (his last message), as epoch seconds;
    /// absent when he never has, or it won't read
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_human: Option<i64>,
    /// a MICA outside this harness holds its lock
    pub active_elsewhere: bool,
    /// the agent session of this harness running it (a file's: the file
    /// session, its agent awake)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// the file it has: a package's file name beside the package (as the
    /// summary's `about`), or an old-store conversation's object (`orphaned`
    /// when its file is gone); absent for an agent with no file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<ConversationAbout>,
    /// the agent is starred (its `meta.json`'s `starred`): sent only when
    /// true, never `false` (fx-microprotocol `docs/star-agents.md`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starred: bool,
    /// the agent is kept awake (its `meta.json`'s `stay-awake`), active or
    /// not: sent only when true, never `false` (item 013528)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stay_awake: bool,
    /// its package, its path from the microspace root (`docs/engineer.agent`);
    /// absent for an agent in the old agent store (fx-microprotocol
    /// `docs/agent-packages.md`, as the summary's `package`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// a file agent whose file is gone: sent only when true
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lost: bool,
    /// a package whose stamp another already has: sent only when true
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy: bool,
    /// it lost a name clash, so has no slug: sent only when true
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clash: bool,
    /// its package could not go where the migration asked (a skipped
    /// folder, a nested microspace): where it went and why, as the
    /// summary's `placed` (fx-microprotocol's `packages::ListingFields`
    /// and `agents::SummaryFields`); absent otherwise
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<String>,
    /// what it will start with (fx-microprotocol's `agents::StartsWith`),
    /// while no session has it: the provider, model, tier and account its
    /// pins and its microspace's config resolve to; absent when they don't
    /// resolve, and for an orphan
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_with: Option<microprotocol::agents::StartsWith>,
    /// an agent no session runs is on the emergency provider (its
    /// `meta.json`'s `emergency`): sent only when true (fx-microprotocol's
    /// `packages::ListingFields`, `docs/emergency-provider.md`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub emergency: bool,
    /// the emergency provider its microspace's config names; absent when
    /// none is set, and for an orphan or a lost agent
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emergency_provider: Option<String>,
    /// the stop on the agent (fx-microprotocol's `agents::Stop`,
    /// `docs/agent-stop.md`), running or not; absent when it has none. An
    /// app reads a running agent's from its summary, so this is for one no
    /// session runs (the suite's design repo's
    /// `docs/2026-11-29-inactive-agent-stop-design.md`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<microprotocol::agents::Stop>,
    /// the agent's status, for one no session of this harness runs:
    /// `active-elsewhere`, `failed`, `stopped-has-mail`, `stopped`, `exited`
    /// or `inactive`, the first that holds (the suite's design repo's
    /// `docs/2026-12-01-agent-states-design.md`); absent while a session
    /// runs it, whose summary says it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<microprotocol::agents::AgentStatus>,
    /// how many of its routed messages wait; absent when none
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<u32>,
}

/// one microspace, as `microspaces` lists it
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrospaceInfo {
    /// its directory: relative to the root, in the workdir form; in an
    /// anonymous harness, the listed folder's absolute path
    pub location: String,
    /// the directory's own name
    pub name: String,
    /// a listed folder with no `.microspace/` (an anonymous harness only)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain: bool,
    /// its microbox's mail recipient, a conversation's stamp, as the
    /// mover's latest report gives it; none: no microbox, or no recipient
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    /// The human nominated the recipient (rather than it following him); given
    /// with `recipient`, and only then
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominated: Option<bool>,
    /// a scratch microspace (its location an absolute path): listed last
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scratch: bool,
}

/// one subfolder, as `folders` lists it
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderInfo {
    /// its own name
    pub name: String,
    /// its location, relative to the root, in the workdir form
    pub location: String,
    /// `make-microspace` would take it (its address aside)
    pub eligible: bool,
    /// why not, for a human: given when not eligible
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `conversation-renamed`: a conversation is renamed, for
/// `rename-conversation`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversationRenamed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub req: Option<String>,
    pub location: String,
    /// the directory name before the rename
    pub conversation: String,
    /// the directory name now; empty while `pending`
    pub renamed: String,
    /// the conversation's stamp, which a rename leaves alone
    pub stamp: String,
    /// its MICA is mid-turn and renames at its next prompt; the name
    /// changes when it announces it (`conversation-changed`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

/// `agent-attached`: an agent attached to a file (fx-microprotocol's
/// `packages::AgentAttached`), boxed in [`Outbound`] for its size
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAttached {
    pub location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub req: Option<String>,
    /// the agent's stamp
    pub agent: String,
    /// the file, as the request named it
    pub path: String,
    /// its package after the rename, from the microspace's root
    pub package: String,
}

/// an `mcp-token-wanted`: a MICA's `mcp-token-wanted`, with the server's
/// `key`, its canonical URL
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpTokenWanted {
    pub key: String,
    /// the agent's name for the server, from its config
    pub server: String,
    pub url: String,
    #[serde(default)]
    pub oauth: microprotocol::ui_events::McpOauthWire,
    pub reason: microprotocol::ui_events::McpTokenReason,
    /// the scope a 403 challenged
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// an MCP server's key: its URL with no trailing slash, and the scheme
/// and host in lower case, so that one server named two ways is one key
pub fn mcp_key(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    format!(
        "{}://{}{path}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    )
}

/// a Red Alert (142614): its topic, and when it started (RFC 3339 with its
/// offset, as the record holds it)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedAlert {
    pub topic: String,
    pub started: String,
    /// who declared it (`human`, or an agent's address); empty when unknown
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// the build limit the human set during the alert (written by `build-queue`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<u32>,
    /// the agents holding a `red-alert` stop mark in this hub (addresses)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<String>,
}

/// what a client asks of the Red Alert (`red-alert` request)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RedAlertAction {
    /// declare (or retitle) with the request's `topic`
    Declare,
    /// end the alert; the agents it stopped stay stopped
    Off,
    /// say how it stands, in the answer
    Status,
    /// lift every `red-alert` stop mark in the macrospace
    LetAllGo,
}

/// one line out, harness to client (`type`-tagged, kebab-case)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Outbound {
    /// the first line to every client
    Hello {
        protocol: u32,
        /// (`version`, `root` and `color` as `Box<str>`, and `host` boxed,
        /// keep `Outbound` under clippy's `result_large_err` limit)
        version: Box<str>,
        /// the session kinds this build can start
        kinds: Vec<String>,
        /// the macrospace root, absolute: every location is relative to it
        /// (absent in an anonymous harness)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root: Option<Box<str>>,
        /// no macrospace: the microspaces are the folders macroscope lists,
        /// each location a folder's absolute path
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        anonymous: bool,
        /// this client's id, as other lines name watchers (a terminal's controller)
        client: u64,
        /// the Mac it runs on, when known
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<Box<Host>>,
        /// the window's colour: the macrospace config's `[macroscope] color`,
        /// as written (macroscope makes sense of it); absent when unset, in
        /// an anonymous harness, and from an older harness
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Box<str>>,
        /// each agent's pinned colour: the macrospace config's
        /// `[macroscope.agent-colors]`, the agent's start stamp to a palette
        /// name, as written (the client makes sense of it); absent when
        /// none, in an anonymous harness, and from an older harness
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        agent_colors: BTreeMap<String, String>,
        /// the colour of an agent with no pin: the macrospace config's
        /// `[macroscope] agent-color-default`, `none` or `auto`, as written
        /// (the client makes sense of it); absent when unset (read as
        /// `auto`), in an anonymous harness, and from an older harness
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_color_default: Option<Box<str>>,
        /// the optional requests this harness takes (`restart-agent`, ...):
        /// absent from an older harness
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    // --- replies: exactly one per request, to the requester only
    Sessions {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        sessions: Vec<SessionInfo>,
    },
    Started {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        kind: String,
        location: String,
        /// the instance's process id, for diagnostics
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    /// a `queue-start`'s agent is up
    AgentStarted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        address: String,
        session: SessionId,
    },
    /// a `queue-start` that came to nothing: why, MICA's own words where it
    /// has some, and the microspace's active agents when it is full
    StartRefused {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        reason: microprotocol::agents::StartRefusal,
        detail: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        active: Vec<microprotocol::agents::AgentEntry>,
    },
    Attached {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        kind: String,
        location: String,
    },
    Detached {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
    },
    Stopped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
    },
    Pong {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
    },
    /// the client gets `output-ticks` from now on
    WatchingOutputTicks {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
    },
    /// the line is queued, as entry `id`
    Queued {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        id: String,
    },
    /// the folder is a microspace now, its microbox at `address`
    MicrospaceMade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        address: String,
    },
    /// the subfolders of `location` (`.`: the root), in walk order
    Folders {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        folders: Vec<FolderInfo>,
    },
    /// the terminal's paused label is now `paused`
    Labelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        paused: bool,
    },
    /// the agent's pause has begun: its first blank Enter is sent
    Pausing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
    },
    /// the agent's `unpause` is sent to its MICA
    Unpaused {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
    },
    /// the agent is being restarted (`was`: an agent was running, or none)
    AgentRestarting {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        was: AgentWas,
    },
    /// the agent is being stopped
    AgentStopping {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        was: AgentWas,
    },
    /// the answer to a `red-alert` request
    RedAlertAnswer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        ok: bool,
        detail: String,
    },
    /// the conversation is nominated (its full directory name)
    Nominated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        conversation: String,
    },
    /// the conversation (its stamp) is linked to the file
    Relinked {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        conversation: String,
        location: String,
        path: String,
    },
    /// a microspace scanned for its packages (fx-microprotocol's
    /// `packages::Rescanned`): `agents` its unarchived agents, `notices` how
    /// many carry a notice (lost, copy, name clash, placed elsewhere)
    Rescanned {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        agents: u32,
        notices: u32,
    },
    /// an agent attached to a file (fx-microprotocol's
    /// `packages::AgentAttached`): `package` its package after the rename,
    /// from the microspace's root
    AgentAttached(Box<AgentAttached>),
    /// an agent detached from its file (fx-microprotocol's
    /// `packages::AgentDetached`): `package` its package after the rename
    AgentDetached {
        location: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        agent: String,
        package: String,
    },
    /// a copied package made a new agent (fx-microprotocol's
    /// `packages::NewAgentMade`): `conversation` its new stamp
    NewAgentMade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        /// the package, as the request named it
        path: String,
        conversation: String,
    },
    /// the entry is withdrawn
    Unqueued {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        id: String,
    },
    /// every microspace under the root
    Microspaces {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        items: Vec<MicrospaceInfo>,
    },
    /// conversations, by microspace, each newest first
    Conversations {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        items: Vec<ConversationInfo>,
    },
    /// the listener is on, on `port`
    Shared {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        port: u16,
    },
    /// the listener is off
    Unshared {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
    },
    /// the folder is listed, as `location`
    FolderAdded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
    },
    /// the folder is off the list
    FolderRemoved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
    },
    /// the phone's token is kept
    PushRegistered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
    },
    /// the phone's token is forgotten (or was never known)
    PushUnregistered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
    },
    /// the client's focus is now `session` (none: none)
    Focused {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    /// the approval is answered as decided
    Decided {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        ask: String,
        decision: Decision,
    },
    /// the ask is dismissed: its summary's `dismissed` names it
    Dismissed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        session: SessionId,
        ask: String,
    },
    /// a scratch microspace made, and the agent `session` started on it
    ScratchMade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        name: String,
        session: SessionId,
    },
    /// a scratch note made: its file (`path`, absolute), the scratch
    /// microspace holding it (`location`, absolute), and the editor session
    /// opened on it (`id`, as `started`'s `session`)
    ScratchNoteMade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        path: String,
        location: String,
        id: SessionId,
    },
    /// an agent is moved to the Bin, for `delete-conversation`
    ConversationRemoved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        /// the conversation directory's name
        conversation: String,
        /// where MICA put it in the Bin; none when MICA removed it (off
        /// macOS, or a MICA before 3.67.0)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bin: Option<String>,
        mail_recipient_cleared: bool,
    },
    /// an agent is archived, for `archive-conversation`: to the requester
    /// alone
    ConversationArchived {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        location: String,
        /// the conversation, as the request's resolved id
        conversation: String,
        /// where it went, from the microspace root (`z_archive/fox.agent`)
        archived: String,
        mail_recipient_cleared: bool,
    },
    /// a conversation is renamed, for `rename-conversation` (boxed: it is
    /// the largest line, and every `Result<_, Outbound>` carries its size)
    ConversationRenamed(Box<ConversationRenamed>),
    /// `done` of `total` agents asked to compact have answered, while any still goes
    /// (`prepare-cold`, 133819; fx-microprotocol's `cold::PrepareColdProgress`)
    PrepareColdProgress {
        done: u32,
        total: u32,
    },
    /// the end of a client's `prepare-cold`, with the counts (fx-microprotocol's
    /// `cold::PrepareColdAnswer`: what is 0 is left out)
    PrepareColdAnswer {
        compacted: u32,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        skipped: BTreeMap<String, u32>,
        #[serde(default, skip_serializing_if = "crate::nav::is_zero")]
        failed: u32,
        #[serde(default, skip_serializing_if = "crate::nav::is_zero")]
        going: u32,
        #[serde(default, skip_serializing_if = "crate::nav::is_zero")]
        not_asked: u32,
    },
    /// a folder's entries, for `list-dir`
    DirListing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        microspace: String,
        path: String,
        entries: Vec<microprotocol::browse::DirEntry>,
    },
    /// a page of a conversation, for `conversation-history`
    HistoryPage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        conversation: String,
        entries: Vec<microprotocol::entry::Entry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default)]
        more: bool,
    },
    /// a browse request refused
    BrowseRefused {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        reason: microprotocol::browse::Refusal,
        message: String,
    },
    /// a scratch request refused: nothing changed, but under `failed`
    ScratchRefused {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        reason: microprotocol::scratch::Refusal,
        message: String,
    },
    /// a request refused (or a line that is no request); `input` is the one
    /// request that gets no reply unless it fails
    ///
    /// `reason`: the code a refused `relink` (since MicroProtocol 4.1.0) or
    /// `repair` (5.0.0) adds, for a front end to act on; absent from every
    /// other error
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Reason>,
        /// the stamp of the file's agent, with an attach's `file-has-agent`
        /// only (fx-microprotocol's `packages::AttachRefused`)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_agent: Option<String>,
    },
    // --- the registry: to every client
    SessionStarted {
        session: SessionId,
        kind: String,
        location: String,
        /// its first summary (boxed: it would make every line larger)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<Box<Value>>,
    },
    /// a session's summary changed (at most one a second per session, the
    /// latest always following)
    SessionUpdated { session: SessionId, summary: Value },
    /// the session is ending: no more traffic, no more requests on it; its
    /// instance is being ended (not sent when the instance exited by itself)
    SessionEnding {
        session: SessionId,
        reason: EndReason,
        /// a `restarting` session's successor, already running and watched
        /// by the same clients
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaced_by: Option<SessionId>,
    },
    /// the session is gone, and so is its instance's process group: a new
    /// session on the same conversation won't meet the old one's lock
    SessionEnded {
        session: SessionId,
        reason: EndReason,
        /// the instance's exit code (absent: killed by a signal, or never seen to exit)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        /// as on `session-ending`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaced_by: Option<SessionId>,
    },
    /// the list of microspaces changed (a folder added or removed): every
    /// one, as `microspaces` lists them
    MicrospacesChanged { items: Vec<MicrospaceInfo> },
    /// an agent asked to see a viewer in a window of its own
    /// (`open-file-viewer` with `window`, 112416): the viewer's session, for
    /// an app to show alone in a new window; it follows the viewer's
    /// `session-started` when the viewer is new
    ShowWindow { session: SessionId },
    // --- mail: to every client
    /// mail waits that couldn't be posted (sent again when its count or
    /// reason changes)
    MailWaiting {
        /// the microspace's location
        microspace: String,
        /// its conversation (absent: the microspace has none yet)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation: Option<String>,
        count: usize,
        reason: MailReason,
    },
    /// that mail was posted after all, or has gone
    MailCleared {
        microspace: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation: Option<String>,
    },
    // --- usage: to every client
    /// the account's usage limits, the latest of their `source` from any
    /// session's core: sent on connect once some core has seen figures, and
    /// again when a newer set arrives
    UsageLimits(Box<microprotocol::ui_events::UsageLimits>),
    /// the account's extra-usage spend (mitp 6.9.0), as `usage-limits`: the
    /// newest `fetched_at` of its `source`, on connect and on change
    UsageSpend(Box<microprotocol::ui_events::UsageSpend>),
    // --- pacing (mitp 6.16.0): to every client
    /// the pacing to the quota: the policy, the speed, the slots; on
    /// connect once worked out, and again on each change
    Pacing(Box<microprotocol::pacing::Pacing>),
    // --- red alert (142614): to every client
    /// the Red Alert the human declared, or none when no alert is on: on connect
    /// and again on each change
    RedAlert { alert: Option<RedAlert> },
    // --- scheduled prompts (mitp 7.18.0): to every client
    /// a microspace's scheduled prompts (its location, as `browse` gives
    /// it): on connect for each microspace that has some, and again on each
    /// change; an empty `prompts` clears the microspace's row
    ScheduledPrompts {
        microspace: String,
        #[serde(default)]
        prompts: Vec<microprotocol::scheduled_prompt::ScheduledPrompt>,
    },
    // --- the navigation tree (`nav`): to every client, once `hello` names
    // `nav-tree`
    /// the folders down to each microspace, each microspace a leaf naming
    /// its location: on connect after the `scheduled-prompts`, and again on
    /// each change
    NavRoot { nodes: Vec<crate::nav::NavNode> },
    /// one microspace's rows, in order: on connect after the `nav-root`, one
    /// per microspace, and again on each change
    NavMicrospace {
        location: String,
        nodes: Vec<crate::nav::NavNode>,
    },
    /// one open row's children, whole and in order (`nav::FEATURE_LEVELS`):
    /// to each client that has the row open, on `nav-open`, and again on
    /// each change. `missing`: the row is gone (`nodes` `[]`); `denied`:
    /// macOS refused the folder, and why; `more`: the rows past the cap
    /// left out
    NavLevel {
        key: String,
        #[serde(default)]
        nodes: Vec<crate::nav::NavNode>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        missing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        denied: Option<String>,
        #[serde(default, skip_serializing_if = "crate::nav::is_zero")]
        more: u32,
    },
    // --- declared processes (`processes`): to every client, once `hello`
    // names `processes`
    /// every declared process this harness knows, whole: on connect after
    /// the `nav-microspace`s (when there is one), and again on each change
    Processes {
        items: Vec<crate::processes::ProcessRow>,
    },
    // --- emergency provider (microprotocol's `docs/emergency-provider.md`)
    /// the Claude accounts (names, which is active, each one's newest
    /// figures) and the emergency providers the microspaces name: on
    /// connect, and again on each change
    ClaudeAccounts(Box<microprotocol::emergency_provider::ClaudeAccounts>),
    // --- place (mitp 6.14.0)
    /// a `place` taken
    PlaceSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
    },
    /// to the local client: a device offers a place and no source is set
    PlaceOffered {
        device: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_name: Option<String>,
    },
    /// the reply to a `place-source`: the source now (null: none)
    PlaceSource {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req: Option<String>,
        device: Option<String>,
    },
    /// to the local client and the source: the place the agents are given
    /// now (null: none, with `why`)
    PlaceChanged {
        place: Option<Box<microprotocol::place::Place>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<microprotocol::place::PlaceGone>,
    },
    // --- MCP sign-ins (mitp 8.10.0): to the stdio client alone
    /// an agent wants the access token of an OAuth MCP server
    McpTokenWanted(Box<McpTokenWanted>),
    /// the human typed `/mcp-login NAME` in an agent: sign in to `key`
    McpLoginAsked { key: String, server: String },
    /// the human typed `/mcp-logout NAME` in an agent: sign out of `key`
    McpLogoutAsked { key: String, server: String },
    /// the agent sessions (a folder's or a file's agent) whose MICA wrote a
    /// line since the last tick, history aside, and the workers (shells and
    /// their running commands) that wrote output: at most once a second,
    /// never with both lists empty, and only to the clients that sent
    /// `watch-output-ticks`; never numbered or kept in the network's resume
    /// log
    OutputTicks {
        sessions: Vec<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        workers: Vec<String>,
    },
    // --- a session's own traffic: to its watchers
    /// one line from the instance, as it sent it
    Event { session: SessionId, payload: Value },
    /// free text from the instance: its stderr, or a stdout line that is not JSON
    Diagnostic { session: SessionId, text: String },
    /// a gate was answered (by any watcher): close it
    GateResolved { session: SessionId, gate: String },
}

/// the code a refused `relink`, `repair`, `attach-agent` or `detach-agent`
/// carries: they have some in common (`not-found`, `held-elsewhere`), which
/// read back as a relink's
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Reason {
    Relink(microprotocol::file_session::RelinkReason),
    Repair(microprotocol::repair::RepairReason),
    Place(PlaceRefusal),
    Attach(microprotocol::packages::AttachReason),
}

impl From<microprotocol::packages::AttachReason> for Reason {
    fn from(reason: microprotocol::packages::AttachReason) -> Self {
        Reason::Attach(reason)
    }
}

/// why a `place` was refused (mitp 6.14.0)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaceRefusal {
    /// a source is set, and the device isn't it
    NotTheSource,
    /// no source is set (the local client is told with `place-offered`)
    NoSource,
    /// from the local client, which has no place of its own
    LocalClient,
}

impl From<PlaceRefusal> for Reason {
    fn from(reason: PlaceRefusal) -> Self {
        Reason::Place(reason)
    }
}

impl From<microprotocol::file_session::RelinkReason> for Reason {
    fn from(reason: microprotocol::file_session::RelinkReason) -> Self {
        Reason::Relink(reason)
    }
}

impl From<microprotocol::repair::RepairReason> for Reason {
    fn from(reason: microprotocol::repair::RepairReason) -> Self {
        Reason::Repair(reason)
    }
}

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use microprotocol::file_session::RelinkReason;
        use microprotocol::packages::AttachReason;
        use microprotocol::repair::RepairReason;
        let code = String::deserialize(deserializer)?;
        let as_json = Value::String(code);
        if let Ok(reason) = serde_json::from_value::<PlaceRefusal>(as_json.clone()) {
            return Ok(Reason::Place(reason));
        }
        let relinks = serde_json::from_value::<RelinkReason>(as_json.clone())
            .is_ok_and(|reason| reason != RelinkReason::Other);
        // a code only an attach has is an attach's
        if let Ok(reason) = serde_json::from_value::<AttachReason>(as_json.clone()) {
            if reason != AttachReason::Other && !relinks {
                return Ok(Reason::Attach(reason));
            }
        }
        // a code only a repair has is a repair's; any other, a relink's
        // (which has a code for what it doesn't know)
        if let Ok(reason) = serde_json::from_value::<RepairReason>(as_json.clone()) {
            if reason != RepairReason::Other {
                let both = serde_json::from_value::<RelinkReason>(as_json.clone())
                    .is_ok_and(|reason| reason != RelinkReason::Other);
                if !both {
                    return Ok(Reason::Repair(reason));
                }
            }
        }
        serde_json::from_value(as_json)
            .map(Reason::Relink)
            .map_err(serde::de::Error::custom)
    }
}

impl Outbound {
    pub fn error(req: Option<String>, session: Option<&str>, message: impl Into<String>) -> Self {
        Outbound::Error {
            req,
            session: session.map(str::to_owned),
            message: message.into(),
            reason: None,
            file_agent: None,
        }
    }

    /// an `attach-agent` or `detach-agent` refused (fx-microprotocol's
    /// `packages::AttachRefused`): `file_agent` with `file-has-agent` only
    pub fn attach_refused(
        req: Option<String>,
        reason: microprotocol::packages::AttachReason,
        message: impl Into<String>,
        file_agent: Option<String>,
    ) -> Self {
        Outbound::Error {
            req,
            session: None,
            message: message.into(),
            reason: Some(reason.into()),
            file_agent,
        }
    }

    /// a `relink` or `repair` refused, with the code for it
    pub fn refused(
        req: Option<String>,
        reason: impl Into<Reason>,
        message: impl Into<String>,
    ) -> Self {
        Outbound::Error {
            req,
            session: None,
            message: message.into(),
            reason: Some(reason.into()),
            file_agent: None,
        }
    }

    /// the `req` it answers, if it is a reply that carries one
    pub fn req(&self) -> Option<&str> {
        match self {
            Outbound::Sessions { req, .. }
            | Outbound::Started { req, .. }
            | Outbound::Attached { req, .. }
            | Outbound::Detached { req, .. }
            | Outbound::Stopped { req, .. }
            | Outbound::Pong { req }
            | Outbound::WatchingOutputTicks { req }
            | Outbound::PlaceSet { req }
            | Outbound::PlaceSource { req, .. }
            | Outbound::Queued { req, .. }
            | Outbound::Unqueued { req, .. }
            | Outbound::Nominated { req, .. }
            | Outbound::Relinked { req, .. }
            | Outbound::Rescanned { req, .. }
            | Outbound::AgentDetached { req, .. }
            | Outbound::NewAgentMade { req, .. }
            | Outbound::Labelled { req, .. }
            | Outbound::MicrospaceMade { req, .. }
            | Outbound::Folders { req, .. }
            | Outbound::Pausing { req, .. }
            | Outbound::Unpaused { req, .. }
            | Outbound::AgentRestarting { req, .. }
            | Outbound::AgentStopping { req, .. }
            | Outbound::RedAlertAnswer { req, .. }
            | Outbound::Microspaces { req, .. }
            | Outbound::Conversations { req, .. }
            | Outbound::Shared { req, .. }
            | Outbound::Unshared { req }
            | Outbound::FolderAdded { req, .. }
            | Outbound::FolderRemoved { req, .. }
            | Outbound::PushRegistered { req }
            | Outbound::PushUnregistered { req }
            | Outbound::Focused { req, .. }
            | Outbound::Decided { req, .. }
            | Outbound::Dismissed { req, .. }
            | Outbound::ScratchMade { req, .. }
            | Outbound::ScratchNoteMade { req, .. }
            | Outbound::ConversationRemoved { req, .. }
            | Outbound::ConversationArchived { req, .. }
            | Outbound::ScratchRefused { req, .. }
            | Outbound::DirListing { req, .. }
            | Outbound::HistoryPage { req, .. }
            | Outbound::BrowseRefused { req, .. }
            | Outbound::AgentStarted { req, .. }
            | Outbound::StartRefused { req, .. }
            | Outbound::Error { req, .. } => req.as_deref(),
            Outbound::ConversationRenamed(renamed) => renamed.req.as_deref(),
            Outbound::AgentAttached(attached) => attached.req.as_deref(),
            _ => None,
        }
    }

    /// the one JSON line, without its newline
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).expect("an outbound line always serialises")
    }
}

/// a line in, read: the request, or the error to send back (with the line's
/// `req` when it had one, so even a bad request can be matched up)
pub fn parse_request(line: &str) -> Result<Request, Outbound> {
    let value: Value = serde_json::from_str(line)
        .map_err(|err| Outbound::error(None, None, format!("not a JSON line: {err}")))?;
    let req = value.get("req").and_then(Value::as_str).map(str::to_owned);
    let session = value
        .get("session")
        .and_then(Value::as_str)
        .map(str::to_owned);
    serde_json::from_value(value).map_err(|err| Outbound::Error {
        req,
        session,
        message: format!("not a request: {err}"),
        reason: None,
        file_agent: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// an outbound frame read as fx-microprotocol's type of it
    fn as_mitp<T: serde::de::DeserializeOwned>(frame: &Outbound) -> T {
        serde_json::from_value(serde_json::to_value(frame).unwrap()).unwrap()
    }

    #[test]
    fn an_attach_and_a_detach_are_asked_and_answered_as_mitp_spells_them() {
        use microprotocol::packages::{self as mitp, AttachReason, AttachRefused};
        assert_eq!(
            parse_request(
                r#"{"type":"attach-agent","req":"a","location":"ms","agent":"S","path":"docs/notes.md"}"#
            )
            .unwrap(),
            Request::AttachAgent {
                req: Some("a".into()),
                location: "ms".into(),
                agent: "S".into(),
                path: "docs/notes.md".into(),
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"detach-agent","location":"ms","agent":"S"}"#).unwrap(),
            Request::DetachAgent {
                req: None,
                location: "ms".into(),
                agent: "S".into(),
            }
        );
        let attached = Outbound::AgentAttached(Box::new(AgentAttached {
            location: "ms".into(),
            req: Some("a".into()),
            agent: "S".into(),
            path: "docs/notes.md".into(),
            package: "docs/notes.md.agent".into(),
        }));
        assert_eq!(attached.req(), Some("a"));
        assert_eq!(serde_json::to_value(&attached).unwrap()["type"], "agent-attached");
        let read: mitp::AgentAttached = as_mitp(&attached);
        assert_eq!(read.package, "docs/notes.md.agent");
        let detached = Outbound::AgentDetached {
            location: "ms".into(),
            req: None,
            agent: "S".into(),
            package: "docs/untitled.agent".into(),
        };
        assert_eq!(serde_json::to_value(&detached).unwrap()["type"], "agent-detached");
        let read: mitp::AgentDetached = as_mitp(&detached);
        assert_eq!(read.package, "docs/untitled.agent");
        let refused = Outbound::attach_refused(
            Some("a".into()),
            AttachReason::FileHasAgent,
            "notes.md has an agent",
            Some("T".into()),
        );
        let read: AttachRefused = as_mitp(&refused);
        assert_eq!(read.reason, Some(AttachReason::FileHasAgent));
        assert_eq!(read.file_agent.as_deref(), Some("T"));
        // a code only an attach has decodes as an attach's
        assert_eq!(
            serde_json::from_value::<Reason>(json!("file-has-agent")).unwrap(),
            Reason::Attach(AttachReason::FileHasAgent)
        );
        assert_eq!(
            serde_json::from_value::<Reason>(json!("not-attached")).unwrap(),
            Reason::Attach(AttachReason::NotAttached)
        );
    }

    #[test]
    fn an_about_is_a_packages_file_name_or_an_old_stores_object() {
        use microprotocol::file_session::About;
        assert_eq!(
            serde_json::from_value::<ConversationAbout>(json!("notes.md")).unwrap(),
            ConversationAbout::Package("notes.md".into())
        );
        let old = serde_json::to_value(About::Folder).unwrap();
        assert_eq!(
            serde_json::from_value::<ConversationAbout>(old.clone()).unwrap(),
            ConversationAbout::Old(About::Folder)
        );
        assert_eq!(
            serde_json::to_value(ConversationAbout::Package("notes.md".into())).unwrap(),
            json!("notes.md")
        );
        assert_eq!(serde_json::to_value(ConversationAbout::Old(About::Folder)).unwrap(), old);
    }

    #[test]
    fn an_archive_is_asked_and_answered_on_the_wire() {
        assert_eq!(
            parse_request(
                r#"{"type":"archive-conversation","req":"a1","location":"ms","conversation":"tabs.agent"}"#
            )
            .unwrap(),
            Request::ArchiveConversation {
                req: Some("a1".into()),
                location: "ms".into(),
                conversation: "tabs.agent".into(),
            }
        );
        let done = Outbound::ConversationArchived {
            req: Some("a1".into()),
            location: "ms".into(),
            conversation: "tabs.agent".into(),
            archived: "z_archive/tabs.agent".into(),
            mail_recipient_cleared: false,
        };
        assert_eq!(done.req(), Some("a1"));
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            json!({"type":"conversation-archived","req":"a1","location":"ms","conversation":"tabs.agent","archived":"z_archive/tabs.agent","mail_recipient_cleared":false})
        );
    }

    #[test]
    fn a_removal_names_where_in_the_bin_it_went_and_nothing_when_it_was_removed() {
        let binned = Outbound::ConversationRemoved {
            req: Some("d1".into()),
            location: "ms".into(),
            conversation: "tabs.agent".into(),
            bin: Some("/home/user/.Trash/tabs.agent".into()),
            mail_recipient_cleared: false,
        };
        assert_eq!(
            serde_json::to_value(&binned).unwrap(),
            json!({"type":"conversation-removed","req":"d1","location":"ms","conversation":"tabs.agent","bin":"/home/user/.Trash/tabs.agent","mail_recipient_cleared":false})
        );
        let removed = Outbound::ConversationRemoved {
            req: Some("d1".into()),
            location: "ms".into(),
            conversation: "tabs.agent".into(),
            bin: None,
            mail_recipient_cleared: false,
        };
        assert_eq!(
            serde_json::to_value(&removed).unwrap(),
            json!({"type":"conversation-removed","req":"d1","location":"ms","conversation":"tabs.agent","mail_recipient_cleared":false})
        );
    }

    #[test]
    fn a_rename_is_asked_and_answered_as_scki_spells_it() {
        assert_eq!(
            parse_request(
                r#"{"type":"rename-conversation","req":"n1","location":"ms","conversation":"2026-11-22-125933+0800","name":"Scratch"}"#
            )
            .unwrap(),
            Request::RenameConversation {
                req: Some("n1".into()),
                location: "ms".into(),
                conversation: "2026-11-22-125933+0800".into(),
                name: "Scratch".into(),
            }
        );
        let done = Outbound::ConversationRenamed(Box::new(ConversationRenamed {
            req: Some("n1".into()),
            location: "ms".into(),
            conversation: "2026-11-22-125933+0800".into(),
            renamed: "2026-11-22-125933+0800-scratch".into(),
            stamp: "2026-11-22-125933+0800".into(),
            pending: false,
        }));
        assert_eq!(
            serde_json::from_str::<Value>(&done.to_line()).unwrap(),
            json!({"type":"conversation-renamed","req":"n1","location":"ms",
                "conversation":"2026-11-22-125933+0800",
                "renamed":"2026-11-22-125933+0800-scratch",
                "stamp":"2026-11-22-125933+0800"})
        );
        assert_eq!(done.req(), Some("n1"));
        let pending = Outbound::ConversationRenamed(Box::new(ConversationRenamed {
            req: None,
            location: "ms".into(),
            conversation: "2026-11-22-125933+0800".into(),
            renamed: String::new(),
            stamp: "2026-11-22-125933+0800".into(),
            pending: true,
        }));
        assert_eq!(
            serde_json::from_str::<Value>(&pending.to_line()).unwrap(),
            json!({"type":"conversation-renamed","location":"ms",
                "conversation":"2026-11-22-125933+0800","renamed":"",
                "stamp":"2026-11-22-125933+0800","pending":true})
        );
        // a client reads it back as it was
        assert_eq!(
            serde_json::from_str::<Outbound>(&pending.to_line()).unwrap(),
            pending
        );
    }

    #[test]
    fn requests_parse_with_and_without_req() {
        assert_eq!(
            parse_request(r#"{"type":"list"}"#).unwrap(),
            Request::List { req: None }
        );
        assert_eq!(
            parse_request(r#"{"type":"start","req":"r1","kind":"agent","location":"a/b"}"#)
                .unwrap(),
            Request::Start {
                req: Some("r1".into()),
                kind: "agent".into(),
                location: "a/b".into(),
                payload: Value::Null,
                lift_stop: false
            }
        );
        // `lift_stop` sits beside the request's own fields, not in the
        // payload the kind gets
        assert_eq!(
            parse_request(
                r#"{"type":"start","kind":"agent","location":"a","payload":{"conversation":"x"},"lift_stop":true}"#
            )
            .unwrap(),
            Request::Start {
                req: None,
                kind: "agent".into(),
                location: "a".into(),
                payload: json!({"conversation": "x"}),
                lift_stop: true
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"input","session":"s1","payload":"interrupt"}"#).unwrap(),
            Request::Input {
                req: None,
                session: "s1".into(),
                payload: json!("interrupt")
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"queue","req":"q","session":"s1","text":"and tabs"}"#)
                .unwrap(),
            Request::Queue {
                req: Some("q".into()),
                session: "s1".into(),
                text: "and tabs".into(),
                append: false,
                rest: serde_json::Map::new(),
            }
        );
        let Request::Queue { rest, .. } = parse_request(
            r#"{"type":"queue","session":"s1","text":"ls","shell":2,"editor_context":{"path":"a.md","rev":null}}"#,
        )
        .unwrap() else {
            panic!("not a queue")
        };
        assert_eq!(rest["shell"], 2);
        assert_eq!(rest["editor_context"]["path"], "a.md");
        assert_eq!(rest.len(), 2);
        let Request::Queue { append, rest, .. } =
            parse_request(r#"{"type":"queue","session":"s1","text":"more","append":true}"#)
                .unwrap()
        else {
            panic!("not a queue")
        };
        assert!(append && rest.is_empty());
        assert_eq!(
            parse_request(r#"{"type":"unqueue","session":"s1","id":"q2"}"#).unwrap(),
            Request::Unqueue {
                req: None,
                session: "s1".into(),
                id: "q2".into()
            }
        );
        assert!(parse_request(r#"{"type":"queue","session":"s1"}"#).is_err());
        assert_eq!(
            parse_request(r#"{"type":"nominate","location":"ms","conversation":"tabs"}"#).unwrap(),
            Request::Nominate {
                req: None,
                location: "ms".into(),
                conversation: "tabs".into()
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"label","req":"l","session":"s3","paused":true}"#).unwrap(),
            Request::Label {
                req: Some("l".into()),
                session: "s3".into(),
                paused: true
            }
        );
        assert!(parse_request(r#"{"type":"label","session":"s3"}"#).is_err());
        assert_eq!(
            parse_request(
                r#"{"type":"make-microspace","req":"m","location":"a/b","address":"ab"}"#
            )
            .unwrap(),
            Request::MakeMicrospace {
                req: Some("m".into()),
                location: "a/b".into(),
                address: Some("ab".into())
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"make-microspace","location":"a/b"}"#).unwrap(),
            Request::MakeMicrospace {
                req: None,
                location: "a/b".into(),
                address: None
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"list-folders","req":"f","location":"a"}"#).unwrap(),
            Request::ListFolders {
                req: Some("f".into()),
                location: "a".into()
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"list-folders"}"#).unwrap(),
            Request::ListFolders {
                req: None,
                location: String::new()
            }
        );
        assert_eq!(
            parse_request(
                r#"{"type":"decide","req":"d","session":"s1","ask":"7","decision":"deny"}"#
            )
            .unwrap(),
            Request::Decide {
                req: Some("d".into()),
                session: "s1".into(),
                ask: "7".into(),
                decision: Decision::Deny,
                choice: None,
            }
        );
        assert!(
            parse_request(r#"{"type":"decide","session":"s1","ask":"7","decision":"y"}"#).is_err()
        );
        assert_eq!(
            parse_request(r#"{"type":"decide","session":"s1","ask":"7","decision":"read-pass"}"#)
                .unwrap(),
            Request::Decide {
                req: None,
                session: "s1".into(),
                ask: "7".into(),
                decision: Decision::ReadPass,
                choice: None,
            }
        );
        // a gate's choice rides beside the decision (mitp 6.6.0)
        assert_eq!(
            parse_request(
                r#"{"type":"decide","session":"s1","ask":"7","decision":"approve","choice":"compact"}"#
            )
            .unwrap(),
            Request::Decide {
                req: None,
                session: "s1".into(),
                ask: "7".into(),
                decision: Decision::Approve,
                choice: Some("compact".into()),
            }
        );
        assert_eq!(
            parse_request(
                r#"{"type":"decide","session":"s1","ask":"7","decision":"five-minutes"}"#
            )
            .unwrap(),
            Request::Decide {
                req: None,
                session: "s1".into(),
                ask: "7".into(),
                decision: Decision::FiveMinutes,
                choice: None,
            }
        );
        // an unknown word is an error, never a deny
        assert!(parse_request(
            r#"{"type":"decide","session":"s1","ask":"7","decision":"ten-minutes"}"#
        )
        .is_err());
        assert_eq!(
            [
                Decision::Approve,
                Decision::Deny,
                Decision::ReadPass,
                Decision::FiveMinutes
            ]
            .map(Decision::answer),
            ["y", "n", "r", "5"]
        );
        assert_eq!(
            parse_request(r#"{"type":"pause","session":"s1"}"#).unwrap(),
            Request::Pause {
                req: None,
                session: "s1".into()
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"unpause","req":"u","session":"s1"}"#).unwrap(),
            Request::Unpause {
                req: Some("u".into()),
                session: "s1".into(),
                lift_stop: false
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"unpause","session":"s1","lift_stop":true}"#).unwrap(),
            Request::Unpause {
                req: None,
                session: "s1".into(),
                lift_stop: true
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"dismiss","session":"s2","ask":"held"}"#).unwrap(),
            Request::Dismiss {
                req: None,
                session: "s2".into(),
                ask: "held".into()
            }
        );
        assert!(parse_request(r#"{"type":"dismiss","session":"s2"}"#).is_err());
        assert_eq!(
            parse_request(
                r#"{"type":"push-register","token":"ab","environment":"sandbox","features":["ended-alert"]}"#
            )
            .unwrap(),
            Request::PushRegister {
                req: None,
                token: "ab".into(),
                environment: Environment::Sandbox,
                features: vec!["ended-alert".into()]
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"restart-agent","req":"r","session":"s5"}"#).unwrap(),
            Request::RestartAgent {
                req: Some("r".into()),
                session: "s5".into(),
                lift_stop: false
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"restart-agent","session":"s5","lift_stop":true}"#)
                .unwrap(),
            Request::RestartAgent {
                req: None,
                session: "s5".into(),
                lift_stop: true
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"stop-agent","session":"s5"}"#).unwrap(),
            Request::StopAgent {
                req: None,
                session: "s5".into()
            }
        );
    }

    #[test]
    fn the_red_alert_lines_read_and_write_as_the_protocol_has_them() {
        assert_eq!(
            parse_request(r#"{"type":"red-alert","req":"r","action":"let-all-go"}"#).unwrap(),
            Request::RedAlert {
                req: Some("r".into()),
                action: RedAlertAction::LetAllGo,
                topic: String::new()
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"red-alert","action":"declare","topic":"x"}"#).unwrap(),
            Request::RedAlert {
                req: None,
                action: RedAlertAction::Declare,
                topic: "x".into()
            }
        );
        let answer = Outbound::RedAlertAnswer {
            req: Some("r".into()),
            ok: true,
            detail: "Red Alert ended: 0 agents still held".into(),
        };
        assert_eq!(answer.req(), Some("r"));
        assert_eq!(
            answer.to_line(),
            r#"{"type":"red-alert-answer","req":"r","ok":true,"detail":"Red Alert ended: 0 agents still held"}"#
        );
        let on = Outbound::RedAlert {
            alert: Some(RedAlert {
                topic: "t".into(),
                started: "2026-12-22T20:00:00+11:00".into(),
                by: "human".into(),
                builds: Some(2),
                held: vec!["maha/a".into()],
            }),
        };
        assert_eq!(
            on.to_line(),
            r#"{"type":"red-alert","alert":{"topic":"t","started":"2026-12-22T20:00:00+11:00","by":"human","builds":2,"held":["maha/a"]}}"#
        );
    }

    #[test]
    fn the_place_lines_read_and_write_as_the_protocol_has_them() {
        let read = parse_request(
            r#"{"type":"place","req":"p1","device":"d1","device_name":"iPhone","place":null}"#,
        )
        .unwrap();
        assert_eq!(
            read,
            Request::Place {
                req: Some("p1".into()),
                device: "d1".into(),
                device_name: Some("iPhone".into()),
                place: None,
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"place-source","req":"s1","device":null}"#).unwrap(),
            Request::PlaceSource {
                req: Some("s1".into()),
                device: None,
            }
        );
        let echo = Outbound::PlaceSource {
            req: Some("s1".into()),
            device: None,
        };
        assert_eq!(
            serde_json::to_string(&echo).unwrap(),
            r#"{"type":"place-source","req":"s1","device":null}"#
        );
        assert_eq!(echo.req(), Some("s1"));
        let gone = Outbound::PlaceChanged {
            place: None,
            why: Some(microprotocol::place::PlaceGone::Stale),
        };
        assert_eq!(
            serde_json::to_string(&gone).unwrap(),
            r#"{"type":"place-changed","place":null,"why":"stale"}"#
        );
        let refused = Outbound::refused(Some("p1".into()), PlaceRefusal::NotTheSource, "no");
        let text = serde_json::to_string(&refused).unwrap();
        assert!(text.contains(r#""reason":"not-the-source""#));
        assert_eq!(serde_json::from_str::<Outbound>(&text).unwrap(), refused);
    }

    #[test]
    fn share_takes_a_token_and_maybe_a_port() {
        assert_eq!(
            parse_request(
                r#"{"type":"share","req":"r","port":8123,"token":"t","place_source":"d1"}"#
            )
            .unwrap(),
            Request::Share {
                req: Some("r".into()),
                port: Some(8123),
                token: "t".into(),
                place_source: Some("d1".into()),
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"share","token":"t"}"#).unwrap(),
            Request::Share {
                req: None,
                port: None,
                token: "t".into(),
                place_source: None,
            }
        );
        assert!(parse_request(r#"{"type":"share"}"#).is_err());
        assert!(parse_request(r#"{"type":"share","port":70000,"token":"t"}"#).is_err());
        assert_eq!(
            parse_request(r#"{"type":"unshare"}"#).unwrap(),
            Request::Unshare { req: None }
        );
    }

    #[test]
    fn every_reply_that_carries_a_req_says_it() {
        let lines = [
            json!({"type":"detached","session":"s1"}),
            json!({"type":"stopped","session":"s1"}),
            json!({"type":"place-set"}),
            json!({"type":"queued","session":"s1","id":"q"}),
            json!({"type":"unqueued","session":"s1","id":"q"}),
            json!({"type":"relinked","conversation":"c","location":"l","path":"p"}),
            json!({"type":"agent-detached","location":"l","agent":"a","package":"p"}),
            json!({"type":"conversations","items":[]}),
            json!({"type":"shared","port":1}),
            json!({"type":"folder-added","location":"l"}),
            json!({"type":"folder-removed","location":"l"}),
            json!({"type":"push-registered"}),
            json!({"type":"push-unregistered"}),
            json!({"type":"focused"}),
            json!({"type":"scratch-made","location":"l","name":"n","session":"s1"}),
            json!({"type":"scratch-note-made","path":"p","location":"l","id":"s1"}),
            json!({"type":"conversation-removed","location":"l","conversation":"c",
                "mail_recipient_cleared":false}),
            json!({"type":"dir-listing","microspace":"m","path":"p","entries":[]}),
            json!({"type":"history-page","conversation":"c","entries":[]}),
        ];
        for mut line in lines {
            let kind = line["type"].as_str().unwrap().to_owned();
            line["req"] = json!("r1");
            let reply: Outbound = serde_json::from_value(line)
                .unwrap_or_else(|err| panic!("{kind}: {err}"));
            assert_eq!(reply.req(), Some("r1"), "{kind}");
        }
    }

    #[test]
    fn replies_say_the_req_they_answer() {
        assert_eq!(
            Outbound::Pong {
                req: Some("p".into())
            }
            .req(),
            Some("p")
        );
        assert_eq!(
            Outbound::error(Some("e".into()), None, "no").req(),
            Some("e")
        );
        assert_eq!(Outbound::Unshared { req: None }.req(), None);
        let labelled = Outbound::Labelled {
            req: Some("l".into()),
            session: "s3".into(),
            paused: false,
        };
        assert_eq!(labelled.req(), Some("l"));
        let pausing = Outbound::Pausing {
            req: Some("p".into()),
            session: "s1".into(),
        };
        assert_eq!(pausing.req(), Some("p"));
        let unpaused = Outbound::Unpaused {
            req: Some("u".into()),
            session: "s1".into(),
        };
        assert_eq!(unpaused.req(), Some("u"));
        assert_eq!(
            unpaused.to_line(),
            r#"{"type":"unpaused","req":"u","session":"s1"}"#
        );
        let dismissed = Outbound::Dismissed {
            req: Some("x".into()),
            session: "s1".into(),
            ask: "7".into(),
        };
        assert_eq!(dismissed.req(), Some("x"));
        assert_eq!(
            dismissed.to_line(),
            r#"{"type":"dismissed","req":"x","session":"s1","ask":"7"}"#
        );
        let restarting = Outbound::AgentRestarting {
            req: Some("a".into()),
            session: "s5".into(),
            was: AgentWas::Asleep,
        };
        assert_eq!(restarting.req(), Some("a"));
        assert_eq!(
            restarting.to_line(),
            r#"{"type":"agent-restarting","req":"a","session":"s5","was":"asleep"}"#
        );
        let stopping = Outbound::AgentStopping {
            req: None,
            session: "s5".into(),
            was: AgentWas::Awake,
        };
        assert_eq!(
            stopping.to_line(),
            r#"{"type":"agent-stopping","session":"s5","was":"awake"}"#
        );
        let made = Outbound::MicrospaceMade {
            req: Some("m".into()),
            location: "a/b".into(),
            address: "b".into(),
        };
        assert_eq!(made.req(), Some("m"));
        let decided = Outbound::Decided {
            req: Some("d".into()),
            session: "s1".into(),
            ask: "7".into(),
            decision: Decision::Approve,
        };
        assert_eq!(decided.req(), Some("d"));
        assert_eq!(
            decided.to_line(),
            r#"{"type":"decided","req":"d","session":"s1","ask":"7","decision":"approve"}"#
        );
        assert_eq!(
            made.to_line(),
            r#"{"type":"microspace-made","req":"m","location":"a/b","address":"b"}"#
        );
        let folders = Outbound::Folders {
            req: Some("f".into()),
            location: "a".into(),
            folders: vec![
                FolderInfo {
                    name: "b".into(),
                    location: "a/b".into(),
                    eligible: true,
                    reason: None,
                },
                FolderInfo {
                    name: "c".into(),
                    location: "a/c".into(),
                    eligible: false,
                    reason: Some("a/c is a microspace already".into()),
                },
            ],
        };
        assert_eq!(folders.req(), Some("f"));
        assert_eq!(
            folders.to_line(),
            r#"{"type":"folders","req":"f","location":"a","folders":[{"name":"b","location":"a/b","eligible":true},{"name":"c","location":"a/c","eligible":false,"reason":"a/c is a microspace already"}]}"#
        );
        let event = Outbound::Event {
            session: "s1".into(),
            payload: json!({"req":"not a reply"}),
        };
        assert_eq!(event.req(), None);
    }

    #[test]
    fn a_refused_relink_carries_its_reason_and_other_errors_none() {
        use microprotocol::file_session::RelinkReason;
        let refused = Outbound::refused(
            Some("r7".into()),
            RelinkReason::FileHasConversation,
            "docs/taken.md already has a conversation",
        );
        assert_eq!(
            serde_json::to_value(&refused).unwrap(),
            json!({
                "type": "error",
                "req": "r7",
                "message": "docs/taken.md already has a conversation",
                "reason": "file-has-conversation",
            })
        );
        let plain = Outbound::error(Some("r8".into()), None, "no");
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"type": "error", "req": "r8", "message": "no"})
        );
    }

    #[test]
    fn a_refused_repair_carries_its_reason_and_a_code_both_share_reads_as_a_relinks() {
        use microprotocol::file_session::RelinkReason;
        use microprotocol::repair::RepairReason;
        let refused = Outbound::refused(
            Some("r1".into()),
            RepairReason::SeveralMatches,
            "2 files fit",
        );
        let line = refused.to_line();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"type":"error","req":"r1","message":"2 files fit","reason":"several-matches"})
        );
        let Outbound::Error { reason, .. } = serde_json::from_str(&line).unwrap() else {
            panic!("not an error")
        };
        assert_eq!(reason, Some(Reason::Repair(RepairReason::SeveralMatches)));
        for (code, expected) in [
            ("no-match", Reason::Repair(RepairReason::NoMatch)),
            ("proposed", Reason::Repair(RepairReason::Proposed)),
            ("search-limit", Reason::Repair(RepairReason::SearchLimit)),
            ("not-an-orphan", Reason::Repair(RepairReason::NotAnOrphan)),
            (
                "held-elsewhere",
                Reason::Relink(RelinkReason::HeldElsewhere),
            ),
            ("not-found", Reason::Relink(RelinkReason::NotFound)),
            ("not-a-file", Reason::Relink(RelinkReason::NotAFile)),
        ] {
            let line = json!({"type":"error","message":"m","reason":code}).to_string();
            let Outbound::Error { reason, .. } = serde_json::from_str(&line).unwrap() else {
                panic!("not an error")
            };
            assert_eq!(reason, Some(expected), "{code}");
        }
        let line = json!({"type":"error","message":"m","reason":"from-the-future"}).to_string();
        let Outbound::Error { reason, .. } = serde_json::from_str(&line).unwrap() else {
            panic!("not an error")
        };
        assert_eq!(reason, Some(Reason::Relink(RelinkReason::Other)));
    }

    #[test]
    fn a_place_refusals_code_reads_as_a_place_one_and_no_other_codes_do() {
        use microprotocol::file_session::RelinkReason;
        use microprotocol::repair::RepairReason;
        let reads = |code: &str| {
            let line = json!({"type":"error","message":"m","reason":code}).to_string();
            let Outbound::Error { reason, .. } = serde_json::from_str(&line).unwrap() else {
                panic!("not an error")
            };
            reason
        };
        for (code, expected) in [
            ("not-the-source", PlaceRefusal::NotTheSource),
            ("no-source", PlaceRefusal::NoSource),
            ("local-client", PlaceRefusal::LocalClient),
        ] {
            assert_eq!(reads(code), Some(Reason::Place(expected)), "{code}");
        }
        for code in [
            "no-match",
            "several-matches",
            "proposed",
            "search-limit",
            "not-an-orphan",
            "held-elsewhere",
            "not-found",
            "not-a-file",
            "file-has-conversation",
        ] {
            let reason = reads(code);
            assert!(
                matches!(reason, Some(Reason::Repair(_) | Reason::Relink(_))),
                "{code} read as {reason:?}"
            );
            assert_ne!(reason, Some(Reason::Relink(RelinkReason::Other)), "{code}");
            assert_ne!(reason, Some(Reason::Repair(RepairReason::Other)), "{code}");
        }
    }

    #[test]
    fn a_repair_request_names_its_conversation_and_location() {
        let request = parse_request(
            r#"{"type":"repair","req":"q","conversation":"2026-11-13-100000+1100","location":"ms"}"#,
        )
        .unwrap();
        assert!(matches!(
            request,
            Request::Repair { ref req, ref conversation, ref location }
                if req.as_deref() == Some("q")
                    && conversation == "2026-11-13-100000+1100"
                    && location == "ms"
        ));
    }

    #[test]
    fn a_prepare_cold_reads_as_mitp_writes_it() {
        let line = serde_json::to_string(&microprotocol::cold::PrepareColdRequest {}).unwrap();
        let request: Request = serde_json::from_str(&line).unwrap();
        assert_eq!(request, Request::PrepareCold);
        // a client's `req` is accepted and ignored
        let request: Request = serde_json::from_str(r#"{"type":"prepare-cold","req":"r1"}"#).unwrap();
        assert_eq!(request, Request::PrepareCold);
    }

    #[test]
    fn the_prepare_cold_frames_are_written_as_mitp_reads_them() {
        let progress = Outbound::PrepareColdProgress { done: 2, total: 5 };
        let theirs = microprotocol::cold::PrepareColdProgress { done: 2, total: 5 };
        assert_eq!(
            serde_json::to_value(&progress).unwrap(),
            serde_json::to_value(&theirs).unwrap()
        );
        let answer = Outbound::PrepareColdAnswer {
            compacted: 3,
            skipped: [("small".to_owned(), 2)].into(),
            failed: 0,
            going: 1,
            not_asked: 0,
        };
        let theirs = microprotocol::cold::PrepareColdAnswer {
            compacted: 3,
            skipped: [("small".to_owned(), 2)].into(),
            failed: 0,
            going: 1,
            not_asked: 0,
        };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            serde_json::to_value(&theirs).unwrap()
        );
    }

    #[test]
    fn a_reminder_cancel_reads_as_mitp_writes_it() {
        let frame = microprotocol::scheduled_prompt::ReminderCancel {
            microspace: "ms".into(),
            stamp: "2026-12-03-100000+1100".into(),
            id: "r1".into(),
        };
        let line = serde_json::to_string(&frame).unwrap();
        let request: Request = serde_json::from_str(&line).unwrap();
        assert_eq!(
            request,
            Request::ReminderCancel {
                microspace: "ms".into(),
                stamp: "2026-12-03-100000+1100".into(),
                id: "r1".into(),
            }
        );
    }

    #[test]
    fn a_reminder_enable_reads_as_mitp_writes_it() {
        let frame = microprotocol::scheduled_prompt::ReminderEnable {
            microspace: "ms".into(),
            stamp: "2026-12-03-100000+1100".into(),
            id: "r1".into(),
            enabled: false,
        };
        let line = serde_json::to_string(&frame).unwrap();
        let request: Request = serde_json::from_str(&line).unwrap();
        assert_eq!(
            request,
            Request::ReminderEnable {
                microspace: "ms".into(),
                stamp: "2026-12-03-100000+1100".into(),
                id: "r1".into(),
                enabled: false,
            }
        );
    }

    #[test]
    fn a_bad_line_is_an_error_keeping_its_req_and_session() {
        let Outbound::Error {
            req,
            session,
            message,
            ..
        } = parse_request(r#"{"type":"frobnicate","req":"r9","session":"s2"}"#).unwrap_err()
        else {
            panic!("not an error")
        };
        assert_eq!(req.as_deref(), Some("r9"));
        assert_eq!(session.as_deref(), Some("s2"));
        assert!(message.starts_with("not a request"), "{message}");

        let Outbound::Error { req, message, .. } = parse_request("nope").unwrap_err() else {
            panic!()
        };
        assert_eq!(req, None);
        assert!(message.starts_with("not a JSON line"), "{message}");
    }

    #[test]
    fn outbound_lines_are_kebab_case_and_omit_absent_fields() {
        let line = Outbound::SessionEnded {
            session: "s1".into(),
            reason: EndReason::LastWatcherLeft,
            code: None,
            replaced_by: None,
        }
        .to_line();
        assert_eq!(
            line,
            r#"{"type":"session-ended","session":"s1","reason":"last-watcher-left"}"#
        );
        let line = Outbound::SessionEnding {
            session: "s1".into(),
            reason: EndReason::Stopped,
            replaced_by: None,
        }
        .to_line();
        assert_eq!(
            line,
            r#"{"type":"session-ending","session":"s1","reason":"stopped"}"#
        );
        let line = Outbound::Started {
            req: None,
            session: "s1".into(),
            kind: "agent".into(),
            location: ".".into(),
            pid: None,
        }
        .to_line();
        assert_eq!(
            line,
            r#"{"type":"started","session":"s1","kind":"agent","location":"."}"#
        );
        let line = Outbound::Pong { req: None }.to_line();
        assert_eq!(line, r#"{"type":"pong"}"#);
        let line = Outbound::ShowWindow {
            session: "s45".into(),
        }
        .to_line();
        assert_eq!(line, r#"{"type":"show-window","session":"s45"}"#);
        let line = Outbound::Event {
            session: "s1".into(),
            payload: json!({"type":"title","activity":"idle"}),
        }
        .to_line();
        assert_eq!(
            line,
            r#"{"type":"event","session":"s1","payload":{"type":"title","activity":"idle"}}"#
        );
        let line = Outbound::GateResolved {
            session: "s1".into(),
            gate: "approve".into(),
        }
        .to_line();
        assert_eq!(
            line,
            r#"{"type":"gate-resolved","session":"s1","gate":"approve"}"#
        );
    }

    #[test]
    fn output_ticks_are_asked_for_answered_and_sent() {
        assert_eq!(
            parse_request(r#"{"type":"watch-output-ticks","req":"t1"}"#).unwrap(),
            Request::WatchOutputTicks {
                req: Some("t1".into())
            }
        );
        let answer = Outbound::WatchingOutputTicks {
            req: Some("t1".into()),
        };
        assert_eq!(
            answer.to_line(),
            r#"{"type":"watching-output-ticks","req":"t1"}"#
        );
        assert_eq!(answer.req(), Some("t1"));
        let tick = Outbound::OutputTicks {
            sessions: vec!["s1".into(), "s2".into()],
            workers: vec![],
        };
        assert_eq!(
            tick.to_line(),
            r#"{"type":"output-ticks","sessions":["s1","s2"]}"#
        );
        assert_eq!(tick.req(), None);
        let back: Outbound = serde_json::from_str(&tick.to_line()).unwrap();
        assert_eq!(back, tick);
        let shells = Outbound::OutputTicks {
            sessions: vec![],
            workers: vec!["20261201130000-aaa1".into()],
        };
        assert_eq!(
            shells.to_line(),
            r#"{"type":"output-ticks","sessions":[],"workers":["20261201130000-aaa1"]}"#
        );
        let back: Outbound = serde_json::from_str(&shells.to_line()).unwrap();
        assert_eq!(back, shells);
    }

    #[test]
    fn outbound_round_trips() {
        let all = [
            Outbound::Hello {
                protocol: PROTOCOL,
                version: "0.1.0".into(),
                kinds: vec!["agent".into()],
                root: Some("/m".into()),
                anonymous: false,
                client: 3,
                host: None,
                color: Some("#0050FF".into()),
                agent_colors: BTreeMap::from([(
                    "2026-11-05-100000+1100".to_owned(),
                    "teal".to_owned(),
                )]),
                agent_color_default: Some("none".into()),
                features: vec!["restart-agent".into(), "stop-agent".into()],
            },
            Outbound::Hello {
                protocol: PROTOCOL,
                version: "0.1.0".into(),
                kinds: vec!["agent".into()],
                root: None,
                anonymous: true,
                client: 3,
                host: None,
                color: None,
                agent_colors: BTreeMap::new(),
                agent_color_default: None,
                features: vec![],
            },
            Outbound::Hello {
                protocol: PROTOCOL,
                version: "0.1.0".into(),
                kinds: vec!["agent".into()],
                root: Some("/m".into()),
                anonymous: false,
                client: 3,
                host: Some(Box::new(Host {
                    id: Some("0123456789abcdef".into()),
                    name: Some("My MacBook Air".into()),
                })),
                color: Some("navy".into()),
                agent_colors: BTreeMap::new(),
                agent_color_default: None,
                features: vec![],
            },
            Outbound::Conversations {
                req: Some("c".into()),
                items: vec![ConversationInfo {
                    location: "ms".into(),
                    id: "2026-11-05-100000+1100-tabs".into(),
                    stamp: "2026-11-05-100000+1100".into(),
                    short: "tabs".into(),
                    slug: Some("tabs".into()),
                    last_active: Some(1_762_297_200),
                    last_human: Some(1_762_297_100),
                    active_elsewhere: false,
                    session: Some("s1".into()),
                    about: None,
                    starred: true,
                    ..ConversationInfo::default()
                }],
            },
            Outbound::Microspaces {
                req: None,
                items: vec![MicrospaceInfo {
                    location: "a/b".into(),
                    name: "b".into(),
                    recipient: Some("2026-11-07-101010+1100".into()),
                    nominated: Some(true),
                    ..MicrospaceInfo::default()
                }],
            },
            Outbound::DirListing {
                req: Some("d".into()),
                microspace: "ms".into(),
                path: "docs".into(),
                entries: vec![microprotocol::browse::DirEntry {
                    name: "a.md".into(),
                    kind: microprotocol::browse::Kind::File,
                    size: 5,
                    modified: "2026-11-14T06:10:00+11:00".into(),
                    head: None,
                }],
            },
            Outbound::HistoryPage {
                req: Some("h".into()),
                conversation: "2026-11-14-060509+1100".into(),
                entries: Vec::new(),
                before: Some("h1:2026-11-14T060509Z:s:3".into()),
                more: true,
            },
            Outbound::BrowseRefused {
                req: None,
                reason: microprotocol::browse::Refusal::BadCursor,
                message: "no".into(),
            },
            Outbound::MicrospacesChanged {
                items: vec![MicrospaceInfo {
                    location: "/home/f/notes".into(),
                    name: "notes".into(),
                    plain: true,
                    ..MicrospaceInfo::default()
                }],
            },
            Outbound::ShowWindow {
                session: "s45".into(),
            },
            Outbound::FolderAdded {
                req: Some("f".into()),
                location: "/home/f/notes".into(),
            },
            Outbound::FolderRemoved {
                req: None,
                location: "/home/f/notes".into(),
            },
            Outbound::SessionUpdated {
                session: "s1".into(),
                summary: json!({"state":"working"}),
            },
            Outbound::Sessions {
                req: Some("r".into()),
                sessions: vec![SessionInfo {
                    session: "s1".into(),
                    kind: "agent".into(),
                    location: ".".into(),
                    watchers: 2,
                    pid: Some(41),
                    summary: Some(json!({"state":"waiting"})),
                }],
            },
            Outbound::Started {
                req: None,
                session: "s1".into(),
                kind: "agent".into(),
                location: "x".into(),
                pid: Some(42),
            },
            Outbound::Attached {
                req: None,
                session: "s1".into(),
                kind: "agent".into(),
                location: "x".into(),
            },
            Outbound::Detached {
                req: None,
                session: "s1".into(),
            },
            Outbound::Stopped {
                req: None,
                session: "s1".into(),
            },
            Outbound::Shared {
                req: Some("r".into()),
                port: 8080,
            },
            Outbound::Unshared { req: None },
            Outbound::Queued {
                req: Some("r".into()),
                session: "s1".into(),
                id: "q1".into(),
            },
            Outbound::Unqueued {
                req: None,
                session: "s1".into(),
                id: "q1".into(),
            },
            Outbound::Labelled {
                req: Some("l".into()),
                session: "s3".into(),
                paused: true,
            },
            Outbound::Pausing {
                req: None,
                session: "s1".into(),
            },
            Outbound::Nominated {
                req: Some("n".into()),
                location: "ms".into(),
                conversation: "2026-11-05-100000+1100-tabs".into(),
            },
            Outbound::error(Some("r".into()), Some("s1"), "no"),
            Outbound::SessionStarted {
                session: "s1".into(),
                kind: "agent".into(),
                location: ".".into(),
                summary: Some(Box::new(json!({"state":"working"}))),
            },
            Outbound::SessionEnding {
                session: "s1".into(),
                reason: EndReason::Shutdown,
                replaced_by: None,
            },
            Outbound::SessionEnded {
                session: "s1".into(),
                reason: EndReason::Exited,
                code: Some(0),
                replaced_by: Some("s2".into()),
            },
            Outbound::Diagnostic {
                session: "s1".into(),
                text: "hm".into(),
            },
            Outbound::MailWaiting {
                microspace: "ms".into(),
                conversation: Some("2026-11-05-100000+1100".into()),
                count: 2,
                reason: MailReason::HeldElsewhere,
            },
            Outbound::MailCleared {
                microspace: "ms".into(),
                conversation: None,
            },
        ];
        for out in all {
            let back: Outbound = serde_json::from_str(&out.to_line()).unwrap();
            assert_eq!(back, out);
        }
    }

    #[test]
    fn a_conversation_says_starred_only_when_it_is() {
        let mut item = ConversationInfo {
            location: "ms".into(),
            id: "2026-11-26-100000+1100-tabs".into(),
            stamp: "2026-11-26-100000+1100".into(),
            short: "tabs".into(),
            slug: Some("tabs".into()),
            last_active: None,
            last_human: None,
            active_elsewhere: false,
            session: None,
            about: None,
            starred: true,
            ..ConversationInfo::default()
        };
        let line = serde_json::to_string(&item).unwrap();
        assert_eq!(
            line,
            r#"{"location":"ms","id":"2026-11-26-100000+1100-tabs","stamp":"2026-11-26-100000+1100","short":"tabs","slug":"tabs","active_elsewhere":false,"starred":true}"#
        );
        item.starred = false;
        let line = serde_json::to_string(&item).unwrap();
        assert!(!line.contains("starred"), "{line}");
        // an older harness's item, with no key, reads as not starred
        let back: ConversationInfo = serde_json::from_str(&line).unwrap();
        assert!(!back.starred);
    }

    #[test]
    fn a_conversation_says_stay_awake_only_when_it_is() {
        let mut item = ConversationInfo {
            location: "ms".into(),
            id: "2026-11-26-100000+1100-tabs".into(),
            stamp: "2026-11-26-100000+1100".into(),
            short: "tabs".into(),
            stay_awake: true,
            ..ConversationInfo::default()
        };
        let line = serde_json::to_string(&item).unwrap();
        assert!(line.contains(r#""stay_awake":true"#), "{line}");
        item.stay_awake = false;
        let line = serde_json::to_string(&item).unwrap();
        assert!(!line.contains("stay_awake"), "{line}");
        // an older harness's item, with no key, reads as not kept awake
        let back: ConversationInfo = serde_json::from_str(&line).unwrap();
        assert!(!back.stay_awake);
    }

    #[test]
    fn a_conversation_says_its_stop_only_when_it_has_one() {
        let mut item = ConversationInfo {
            location: "ms".into(),
            id: "2026-11-26-100000+1100-tabs".into(),
            stamp: "2026-11-26-100000+1100".into(),
            short: "tabs".into(),
            stop: Some(microprotocol::agents::Stop {
                state: microprotocol::agents::StopState::Stopped,
                by: "human".into(),
                at: "2026-11-30 01:00:00+11:00".into(),
                cause: String::new(),
            }),
            ..ConversationInfo::default()
        };
        let line = serde_json::to_value(&item).unwrap();
        assert_eq!(
            line["stop"],
            serde_json::json!({"state":"stopped","by":"human","at":"2026-11-30 01:00:00+11:00"})
        );
        let back: ConversationInfo = serde_json::from_value(line).unwrap();
        assert_eq!(back, item);
        item.stop = None;
        let line = serde_json::to_string(&item).unwrap();
        assert!(!line.contains("stop"), "{line}");
        // an older harness's item, with no key, reads as having none
        let back: ConversationInfo = serde_json::from_str(&line).unwrap();
        assert_eq!(back.stop, None);
    }

    #[test]
    fn a_conversation_says_its_status_and_mail_only_when_it_has_them() {
        let mut item = ConversationInfo {
            location: "ms".into(),
            id: "2026-12-01-100000+1100-tabs".into(),
            stamp: "2026-12-01-100000+1100".into(),
            short: "tabs".into(),
            status: Some(microprotocol::agents::AgentStatus::StoppedHasMail),
            mail: Some(2),
            ..ConversationInfo::default()
        };
        let line = serde_json::to_value(&item).unwrap();
        assert_eq!(line["status"], "stopped-has-mail");
        assert_eq!(line["mail"], 2);
        let back: ConversationInfo = serde_json::from_value(line).unwrap();
        assert_eq!(back, item);
        item.status = None;
        item.mail = None;
        let line = serde_json::to_string(&item).unwrap();
        assert!(!line.contains("status") && !line.contains("mail"), "{line}");
        // an older harness's item, with neither key, reads as having none
        let back: ConversationInfo = serde_json::from_str(&line).unwrap();
        assert_eq!((back.status, back.mail), (None, None));
    }

    #[test]
    fn a_conversation_says_its_package_and_notices_only_when_it_has_them() {
        let mut item = ConversationInfo {
            location: "ms".into(),
            id: "docs/engineer.agent".into(),
            stamp: "2026-11-27-100000+1100".into(),
            short: "100000".into(),
            package: Some("docs/engineer.agent".into()),
            lost: true,
            copy: true,
            clash: true,
            placed: Some("put in $/ (docs/ is skipped)".into()),
            ..ConversationInfo::default()
        };
        let line = serde_json::to_string(&item).unwrap();
        assert!(
            line.ends_with(r#""package":"docs/engineer.agent","lost":true,"copy":true,"clash":true,"placed":"put in $/ (docs/ is skipped)"}"#),
            "{line}"
        );
        (item.package, item.lost, item.copy, item.clash, item.placed) =
            (None, false, false, false, None);
        let line = serde_json::to_string(&item).unwrap();
        for key in ["package", "lost", "copy", "clash", "placed"] {
            assert!(!line.contains(key), "{line}");
        }
        assert_eq!(
            serde_json::from_str::<ConversationInfo>(&line).unwrap(),
            item
        );
    }

    #[test]
    fn rescan_is_answered_rescanned() {
        assert_eq!(
            parse_request(r#"{"type":"rescan","location":"ms","req":"r7"}"#).unwrap(),
            Request::Rescan {
                req: Some("r7".into()),
                location: "ms".into(),
            }
        );
        let reply = Outbound::Rescanned {
            req: Some("r7".into()),
            location: "ms".into(),
            agents: 14,
            notices: 2,
        };
        assert_eq!(reply.req(), Some("r7"));
        // the fixture's line, as fx-microprotocol's `packages::Rescanned` reads it
        let line = serde_json::to_string(&reply).unwrap();
        let theirs: microprotocol::packages::Rescanned = serde_json::from_str(&line).unwrap();
        assert_eq!((theirs.agents, theirs.notices), (14, 2));
        assert_eq!(
            serde_json::to_value(&reply).unwrap(),
            serde_json::json!({"type":"rescanned","req":"r7","location":"ms","agents":14,"notices":2})
        );
    }

    #[test]
    fn new_agent_from_copy_is_answered_new_agent_made() {
        use microprotocol::packages::{NewAgentFromCopy, NewAgentMade};
        // the request as fx-microprotocol's `packages::NewAgentFromCopy` writes it
        let theirs = NewAgentFromCopy {
            location: "ms".into(),
            path: "docs/Untitled.agent".into(),
            req: Some("r8".into()),
        };
        let line = serde_json::to_string(&theirs).unwrap();
        assert_eq!(
            parse_request(&line).unwrap(),
            Request::NewAgentFromCopy {
                req: Some("r8".into()),
                location: "ms".into(),
                path: "docs/Untitled.agent".into(),
            }
        );
        let reply = Outbound::NewAgentMade {
            req: Some("r8".into()),
            location: "ms".into(),
            path: "docs/Untitled.agent".into(),
            conversation: "2026-12-02-170000+0800".into(),
        };
        assert_eq!(reply.req(), Some("r8"));
        let made: NewAgentMade = serde_json::from_str(&serde_json::to_string(&reply).unwrap()).unwrap();
        assert_eq!(
            (made.path.as_str(), made.conversation.as_str(), made.req.as_deref()),
            ("docs/Untitled.agent", "2026-12-02-170000+0800", Some("r8"))
        );
        // a refusal's codes read back as fx-microprotocol names them
        use microprotocol::file_session::RelinkReason;
        for (reason, code) in [(RelinkReason::HeldElsewhere, "held-elsewhere"), (RelinkReason::NotFound, "not-found")] {
            let refused = serde_json::to_value(Outbound::refused(Some("r8".into()), reason, "no")).unwrap();
            assert_eq!(refused["reason"], code);
        }
    }

    #[test]
    fn an_anonymous_hello_has_no_root_and_plain_is_only_said_when_true() {
        let line = Outbound::Hello {
            protocol: 1,
            version: "0.1.0".into(),
            kinds: vec![],
            root: None,
            anonymous: true,
            client: 1,
            host: None,
            color: None,
            agent_colors: BTreeMap::new(),
            agent_color_default: None,
            features: vec![],
        }
        .to_line();
        assert_eq!(
            line,
            r#"{"type":"hello","protocol":1,"version":"0.1.0","kinds":[],"anonymous":true,"client":1}"#
        );
        let info = |plain| MicrospaceInfo {
            location: "/n".into(),
            name: "n".into(),
            plain,
            ..MicrospaceInfo::default()
        };
        assert_eq!(
            serde_json::to_string(&info(false)).unwrap(),
            r#"{"location":"/n","name":"n"}"#
        );
        assert_eq!(
            serde_json::to_string(&info(true)).unwrap(),
            r#"{"location":"/n","name":"n","plain":true}"#
        );
        let mailed = MicrospaceInfo {
            recipient: Some("2026-11-07-101010+1100".into()),
            nominated: Some(false),
            ..info(false)
        };
        assert_eq!(
            serde_json::to_string(&mailed).unwrap(),
            r#"{"location":"/n","name":"n","recipient":"2026-11-07-101010+1100","nominated":false}"#
        );
        assert_eq!(
            parse_request(r#"{"type":"add-folder","req":"a","path":"/n"}"#).unwrap(),
            Request::AddFolder {
                req: Some("a".into()),
                path: "/n".into()
            }
        );
        assert_eq!(
            parse_request(r#"{"type":"remove-folder","location":"/n"}"#).unwrap(),
            Request::RemoveFolder {
                req: None,
                location: "/n".into()
            }
        );
    }

    #[test]
    fn an_mcp_key_is_the_url_with_no_trailing_slash_and_its_scheme_and_host_lowered() {
        assert_eq!(
            mcp_key("HTTPS://MCP.Example.com:8443/Path/X/"),
            "https://mcp.example.com:8443/Path/X"
        );
        assert_eq!(mcp_key("https://Example.com/"), "https://example.com");
        assert_eq!(mcp_key("https://Example.com?A=B"), "https://example.com?A=B");
        assert_eq!(mcp_key(" not-a-url/ "), "not-a-url");
    }

    #[test]
    fn the_mcp_messages_are_spelt_as_the_design_says_and_a_token_never_shows_in_debug() {
        use microprotocol::mcp::Secret;
        use microprotocol::ui_events::{McpOauthWire, McpTokenReason, McpTokenState};
        let token = parse_request(
            r#"{"type":"mcp-token","key":"https://a.example","authorization":"Bearer xyz","state":"ok"}"#,
        )
        .unwrap();
        assert_eq!(
            token,
            Request::McpToken {
                req: None,
                key: "https://a.example".into(),
                authorization: Some(Secret::new("Bearer xyz")),
                state: McpTokenState::Ok,
            }
        );
        assert!(!format!("{token:?}").contains("xyz"));
        assert_eq!(
            parse_request(r#"{"type":"mcp-token","key":"k","authorization":null,"state":"needs_sign_in"}"#)
                .unwrap(),
            Request::McpToken {
                req: None,
                key: "k".into(),
                authorization: None,
                state: McpTokenState::NeedsSignIn,
            }
        );
        let wanted = Outbound::McpTokenWanted(Box::new(McpTokenWanted {
            key: "https://a.example".into(),
            server: "a".into(),
            url: "https://A.example/".into(),
            oauth: McpOauthWire {
                scopes: vec!["read".into()],
                ..McpOauthWire::default()
            },
            reason: McpTokenReason::InsufficientScope,
            scope: Some("write".into()),
        }));
        assert_eq!(
            serde_json::to_value(&wanted).unwrap(),
            json!({"type":"mcp-token-wanted","key":"https://a.example","server":"a",
                "url":"https://A.example/","oauth":{"scopes":["read"]},
                "reason":"insufficient_scope","scope":"write"})
        );
        assert_eq!(
            serde_json::to_value(Outbound::McpLoginAsked {
                key: "k".into(),
                server: "a".into()
            })
            .unwrap(),
            json!({"type":"mcp-login-asked","key":"k","server":"a"})
        );
        assert_eq!(
            serde_json::to_value(Outbound::McpLogoutAsked {
                key: "k".into(),
                server: "a".into()
            })
            .unwrap(),
            json!({"type":"mcp-logout-asked","key":"k","server":"a"})
        );
    }
}
