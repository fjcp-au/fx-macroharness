//! Agent sessions: one MICA (`fx-microharness`, the JSONL protocol on
//! stdio) per session, at a microspace's root. The harness relays MICA's
//! lines to the watchers as they are, and routes the watchers' replies back.
//! This runtime decides the few things several watchers make necessary:
//!
//! - **Gates:** the first answer wins, the rest are refused; the `shell`
//!   gate goes to the watcher who submitted the line alone
//! - **Replays:** MICA owns them (`history-begin` … `history-done`, whole); a
//!   replay a watcher asks for, or one asked for it as it attaches, goes to
//!   MICA with a tag of the harness's own, and the bracket echoing that tag
//!   goes to that watcher alone; an untagged bracket (`start`, `switch`)
//!   goes to every watcher there when it began
//! - **Asks:** each gate has a serial, counted on from the session's start
//!   in milliseconds, so it is unique across harness runs too; an open
//!   approval or question is an ask by that id, and a `decide` answers an
//!   approval by it, or is refused
//! - **Last values:** a replay re-sends no state, so the latest `hello`,
//!   provider, conversation, working directory, title and the open gate are
//!   kept here and given to each watcher as it attaches
//! - **A gate that can't wait for ever:** an attaching watcher's open gate
//!   follows its replay, but if the replay hasn't ended within `GATE_WAIT`
//!   the gate goes out anyway (`due`), and again after a late replay (a
//!   front end holds one gate, so the second is the same gate, not two)
//! - **Traced:** each attach, replay asked, replay ended and gate given is a
//!   line of the catch-up trace (`trace`), with the session's label
//! - **Open tool calls:** a `tool-banner` opens a call and its `tool-result`
//!   closes it, matched by `call`; the prompt and a `hello` clear them all,
//!   as no result may come;
//!   the summary says `tool` while one is open and the agent is working, and `open_call`
//!   (`tool`, `call` and `more`) names the oldest one with a valid name and id (114831)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use microprotocol::agents::Role;
use microprotocol::file_session::{View, FILE_FLAG, VIEW_FLAG};
use microprotocol::limits::{Limit, LimitSummary};
use microprotocol::ui_events::{
    GateReply, GateRequest, Request, HELLO_FEATURE_PAUSE, HELLO_FEATURE_STAY_AWAKE,
    HELLO_FEATURE_UNPAUSE,
};
use microprotocol_util::claude_accounts;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::workdir;
use serde::Deserialize;
use serde_json::{json, Value};

use macroharness_process::Launch;
use macroharness_wire::kind::{
    payload_dir, start_dir, Asked, Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime,
};
use macroharness_wire::wire::Decision;

use crate::trace;

/// how long an attaching watcher's open gate waits for its replay to end
/// before it is sent anyway: MICA answers a replay at once from its reader
/// thread, and the longest replays seen take well under a second, so five
/// seconds is long past a healthy one yet short beside a person looking at
/// "Starting…"
pub const GATE_WAIT: Duration = Duration::from_secs(5);

/// the kind's name on the wire
pub const KIND: &str = "agent";

/// the gate requests' `type`s, and the replies that answer gates
const GATE_TYPES: &[&str] = &["prompt", "approve", "reply", "shell"];
const REPLY_TYPES: &[&str] = &[
    "line",
    "pause",
    "unpause",
    "quit",
    "decision",
    "answer",
    "shell",
    "eof",
    "interrupted",
];
/// the inbound requests that ask for a replay
const REPLAY_TYPES: &[&str] = &["replay", "replay-more"];
/// the last-value events, in the order a late watcher gets them; `limit`
/// (a usage limit, or the bare form for none) is relayed as MICA sends it
/// and folded into the summary (`limited`, `limit`), so a late watcher
/// learns of a limit either way
const LAST_VALUE_TYPES: &[&str] = &[
    "hello",
    "provider-changed",
    "conversation-changed",
    "cwd-changed",
    "agent-progress",
    "title",
    "limit",
];
/// the lines only the harness writes to MICA (`harness`, `editors`,
/// `urgent-mail`, `place`, `harness-event`, `stop-pending`, `mcp-token`): refused from a
/// watcher, so no client can pass one off as the harness's (the location
/// design), nor hand an agent a token
pub const HARNESS_ONLY_TYPES: &[&str] = &[
    "harness",
    "editors",
    "urgent-mail",
    "place",
    "pacing-answer",
    "harness-event",
    "stop-pending",
    "mcp-token",
];
/// the harness's own input (`macroharness_prompts::idle::HARNESS_CLIENT`,
/// which core's tests hold it equal to)
pub const HARNESS_INPUT: ClientId = 0;
/// a `line`'s fields only the harness sets: `origin` (the line is not typed),
/// `by` (who sent a slash command, which MICA runs with no y/N) and
/// `mail_ids` (the mail a nudge carries); a client's are dropped, so no
/// client can pass its line off as a sent command or a mail nudge
const HARNESS_LINE_FIELDS: &[&str] = &["origin", "by", "mail_ids"];

/// a client's `line` fields, less the ones only the harness sets
pub fn drop_harness_fields(line: &mut serde_json::Map<String, Value>) {
    for field in HARNESS_LINE_FIELDS {
        line.remove(*field);
    }
}
/// the harness's own replay tags start with this
const TAG_PREFIX: &str = "maha-";
/// the most open tool calls kept by id: past it a banner opens no more (the
/// field is already true), so a MICA that never sends results can't grow it
const MAX_OPEN_CALLS: usize = 64;
/// how a Chrome tool's approval `command` starts (`chrome-open-unsandboxed:
/// ...`, or `chrome-open: ...` once the tool-surface rename, item 022606,
/// drops the suffix): MICA never opens the five-minute pass for one. This
/// depends on MICA's command text: fx-microharness `chrome.rs` builds it as
/// `{tool}-unsandboxed: ...`; a test holds both spellings; if the base name
/// changes, the guard fails open (a plain yes, never a pass). A stopgap until
/// the wire carries a flag for it (backlog item 20261122132423)
const CHROME_PREFIX: &str = "chrome-";
/// how MICA's approval to change the pacing starts (`set-pacing: ...`): a
/// pacing change is approved one at a time, so the five-minute pass is never
/// offered for it
const SET_PACING_PREFIX: &str = "set-pacing:";
/// the approvals whose `command` starts so never offer the five-minute pass
const NO_PASS_PREFIXES: &[&str] = &[CHROME_PREFIX, SET_PACING_PREFIX];

/// whether `command` is MICA's approval of a toolbox's gated line (MICA
/// 3.74 on: `{tool} --- {line}`, e.g. `set-pacing --- pacing-set {...}`,
/// fx-microharness `tool_asks.rs`): asked on every line, so MICA never
/// opens the five-minute pass for one (113452)
fn a_tool_line(command: &str) -> bool {
    command.split_once(" --- ").is_some_and(|(tool, _)| {
        !tool.is_empty() && tool.chars().all(|c| c.is_ascii_lowercase() || c == '-')
    })
}

/// MICA's flags for a new agent conversation (agent-starting design): its
/// name, the provider and model written to its `meta.json`, who started
/// it and its role
pub const NAME_FLAG: &str = "--name";
pub const PIN_PROVIDER_FLAG: &str = "--pin-provider";
pub const PIN_MODEL_FLAG: &str = "--pin-model";
pub const STARTER_FLAG: &str = "--starter";
pub const ROLE_FLAG: &str = "--role";
/// the tier a new conversation pins instead of a provider and model
/// (model-tiers design): passed only when the payload carries one
pub const TIER_FLAG: &str = "--tier";
/// the agent's home, a directory inside the microspace (agent-home design):
/// passed only when the payload carries one, as for `--tier`
pub const HOME_FLAG: &str = "--home";

/// an agent session's start options (`start`'s `payload`)
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StartOptions {
    /// MICA's conversation argument: a name, stamp prefix, slug or time;
    /// `-` (the default) for a new one
    conversation: Option<String>,
    /// a new conversation's provider and model, pinned in its `meta.json`
    /// (`--pin-provider`, `--pin-model`); a resumed one keeps its own
    provider: Option<String>,
    model: Option<String>,
    /// a new conversation's name (`--name`), and so its `CODE/NAME` address
    name: Option<String>,
    /// the agent that started it, as `CODE/NAME` (`--starter`); absent: the human
    starter: Option<String>,
    /// what it is for (`--role`)
    role: Option<Role>,
    /// where MICA starts: a directory inside the microspace, relative to its
    /// root (the session's location stays the root)
    cwd: Option<String>,
    /// a new conversation's tier (`--tier`): with it, `provider` and `model`
    /// are dropped, so the agent pins only the tier
    tier: Option<String>,
    /// the agent's home (`--home`): a directory inside the microspace,
    /// relative to its root, checked as `cwd` is
    home: Option<String>,
    /// a new agent attached to a file (`--file`): its path, relative to the
    /// microspace's root (one-kind-of-agent design)
    file: Option<String>,
    /// the attached file's view (`--view`): `editor` or `viewer`; sent
    /// with `file`, as MICA refuses one alone
    view: Option<View>,
}

/// how to run MICA for a session at `dir`: refused unless `dir` is a
/// microspace (it has a `.microspace/`), since MICA refuses one otherwise,
/// or when the payload's `cwd` isn't a directory inside it. `anonymous`
/// (an anonymous harness) passes `--anonymous`, so a plain folder opens
/// too (a microspace opens as itself, flag or not)
pub fn launch(dir: &Path, payload: &Value, mica: &str, anonymous: bool) -> Result<Launch, String> {
    let options: StartOptions = match payload {
        Value::Null => StartOptions::default(),
        other => serde_json::from_value(other.clone())
            .map_err(|err| format!("bad agent start payload: {err}"))?,
    };
    if !anonymous && !macroharness_wire::walked::is_dir(&dir.join(".microspace")) {
        return Err(format!(
            "{} is not a microspace (it has no .microspace/)",
            dir.display()
        ));
    }
    let conversation = options.conversation.unwrap_or_else(|| "-".into());
    let mut args = Vec::new();
    if anonymous {
        args.push("--anonymous".to_owned());
    }
    // the new agent's own flags apply to a new conversation only: a resumed
    // one keeps its name, pin, starter and role (in its `meta.json`)
    if conversation == "-" {
        let role = options
            .role
            .and_then(|role| serde_json::to_value(role).ok())
            .and_then(|role| role.as_str().map(str::to_owned));
        // a tier replaces the pair: MICA's starter sends both, for an older
        // harness, and the agent should follow the tier, not the pair; an
        // empty tier is none, as `start-agent` sends it
        let tier = options.tier.filter(|tier| !tier.is_empty());
        let (provider, model) = match &tier {
            Some(_) => (None, None),
            None => (options.provider, options.model),
        };
        if let Some(file) = &options.file {
            let relative = workdir::normalise(file)
                .filter(|relative| relative != ".")
                .ok_or_else(|| format!("file {file:?} is outside the microspace"))?;
            args.extend([FILE_FLAG.to_owned(), relative]);
        }
        let view = options
            .view
            .and_then(|view| serde_json::to_value(view).ok())
            .and_then(|view| view.as_str().map(str::to_owned));
        if view.is_some() != options.file.is_some() {
            return Err("a file and a view go together".into());
        }
        for (flag, value) in [
            (VIEW_FLAG, view),
            (NAME_FLAG, options.name),
            (PIN_PROVIDER_FLAG, provider),
            (PIN_MODEL_FLAG, model),
            (TIER_FLAG, tier),
            (STARTER_FLAG, options.starter),
            (ROLE_FLAG, role),
        ] {
            if let Some(value) = value {
                args.extend([flag.to_owned(), value]);
            }
        }
    }
    // MICA takes its launch directory as the microspace root, so it always
    // runs there; a start in a subdirectory is `--cwd`, relative to the root
    // (checked here first, so a bad one gets the harness's own error)
    let place = if anonymous { "folder" } else { "microspace" };
    if let Some(cwd) = options.cwd {
        start_dir(dir, &cwd, place)?;
        let relative = workdir::normalise(&cwd).expect("checked by start_dir");
        args.extend(["--cwd".to_owned(), relative]);
    }
    // the home is checked as the cwd is, and passed only when asked for
    if let Some(home) = options.home {
        payload_dir("home", dir, &home, place)?;
        let relative = workdir::normalise(&home).expect("checked by start_dir");
        args.extend([HOME_FLAG.to_owned(), relative]);
    }
    args.push(conversation);
    Ok(Launch {
        program: mica.into(),
        args,
        dir: PathBuf::from(dir),
        env: vec![],
        pty: None,
    })
}

/// whether a front end's input is MICA's (a gate reply, an interrupt, a
/// replay request, an `urgent-mail` line), not a view's: a file's view
/// refuses it, as it runs no agent
pub fn is_agent_input(payload: &Value) -> bool {
    is_interrupt(payload)
        || type_of(payload).is_some_and(|kind| {
            REPLY_TYPES.contains(&kind) || REPLAY_TYPES.contains(&kind) || kind == "urgent-mail"
        })
}

/// a gate MICA is waiting on
#[derive(Debug)]
struct Gate {
    /// which gate this is, so a late watcher's deferred copy can't revive an old one
    serial: u64,
    name: &'static str,
    request: Value,
    /// an approval's subject
    subject: Option<String>,
    /// the tool call an approval is for, when MICA said (mitp 5.19.0)
    call_id: Option<String>,
    /// an approval that offered the read pass (its request carried a
    /// `read_pass_host`, empty or not): `r` may answer it; the host, for the
    /// `approval`'s `pass_host`
    read_pass: Option<String>,
    /// an approval's `choices` (mitp 6.6.0): `choose` may answer it with
    /// one's id; the summary's `pending` carries them
    choices: Vec<microprotocol::limits::Choice>,
    /// with `choices`, the one to highlight, as the approve line gave it
    default: Option<String>,
    answered: bool,
    /// the one watcher the gate is for (the `shell` gate's submitter); `None`: everyone
    owner: Option<ClientId>,
}

impl Gate {
    /// whether `5` would open MICA's five-minute pass: not for an approval
    /// that offers a read pass, nor a Chrome tool's (`chrome-*`), where MICA
    /// takes `5` as a plain yes for that call alone, nor a pacing change's
    /// (`set-pacing:`), nor a toolbox's gated line's (`{tool} --- ...`)
    fn five_minutes(&self) -> bool {
        self.read_pass.is_none()
            && !self.subject.as_deref().is_some_and(|command| {
                a_tool_line(command)
                    || NO_PASS_PREFIXES
                        .iter()
                        .any(|prefix| command.starts_with(prefix))
            })
    }

    fn route(&self) -> Route {
        self.owner.map_or(Route::All, Route::Only)
    }
}

/// a replay the harness asked for, until its bracket arrives
#[derive(Debug)]
struct Tagged {
    watcher: ClientId,
    /// the client's own tag, restored on the way out (`None`: the harness asked)
    client_tag: Option<String>,
    /// the gate (by serial) to give the watcher once its replay is over
    gate_after: Option<u64>,
    /// when the replay was asked for
    asked: Instant,
    /// while the gate waits for the replay: when it goes out anyway
    wait_until: Option<Instant>,
}

/// the replay going by
#[derive(Debug)]
enum Bracket {
    /// untagged (`start`, `switch`): the watchers there when it began
    Everyone { joined: Vec<ClientId> },
    /// tagged: one watcher's
    One {
        watcher: ClientId,
        gate_after: Option<u64>,
        tag: String,
        asked: Instant,
    },
}

/// one agent session's view of its MICA
#[derive(Debug, Default)]
pub struct Agent {
    /// the latest of each last-value event, by type
    last_values: BTreeMap<&'static str, Value>,
    /// the last gate request, until the next one replaces it
    gate: Option<Gate>,
    gates_seen: u64,
    /// the watcher whose answer took the last `prompt`
    submitter: Option<ClientId>,
    /// replays asked for, by the harness's tag
    tags: BTreeMap<String, Tagged>,
    tags_made: u64,
    bracket: Option<Bracket>,
    /// a `/restart` line went to MICA, and its new hello hasn't come: a MICA
    /// not offered `restart-requested` re-executes itself on the same
    /// pipes, so nothing may be sent to it until then, and a watcher that
    /// attaches meanwhile gets the new start's replay, not a request
    restarting: bool,
    /// the time of MICA's last output line, truncated to the minute (so a
    /// working agent doesn't change its summary every interval)
    output_at: Option<String>,
    /// the session's id, for the trace
    label: String,
    /// the ask id of the last approval MICA opened, until its next hello:
    /// a pacing yes counts only for this one (sp-maha-1)
    last_approval: Option<u64>,
    /// the tool calls MICA has open, oldest first: each one's `call` id and its tool name when
    /// both are valid to show (`open_call`)
    calls: Vec<(String, Option<String>)>,
}

impl Agent {
    /// its gates' serials start at the time now, in milliseconds
    pub fn new() -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        Self {
            gates_seen: u64::try_from(now).unwrap_or(0),
            ..Self::default()
        }
    }

    /// the session's id, named in its trace lines
    #[must_use]
    pub fn labelled(mut self, label: &str) -> Self {
        label.clone_into(&mut self.label);
        self
    }

    fn trace(&self, event: &str) {
        trace::note(&self.label, event);
    }

    fn open_gate(&mut self) -> Option<&mut Gate> {
        self.gate.as_mut().filter(|gate| !gate.answered)
    }

    fn new_tag(&mut self, tagged: Tagged) -> String {
        self.tags_made += 1;
        let tag = format!("{TAG_PREFIX}{}", self.tags_made);
        self.tags.insert(tag.clone(), tagged);
        tag
    }

    /// where a line inside the current bracket goes
    fn bracket_route(&self) -> Route {
        match &self.bracket {
            None => Route::All,
            Some(Bracket::Everyone { joined }) if joined.is_empty() => Route::All,
            Some(Bracket::Everyone { joined }) => Route::AllBut(joined.clone()),
            Some(Bracket::One { watcher, .. }) => Route::Only(*watcher),
        }
    }

    fn history_begin(&mut self, mut payload: Value) -> Outcome {
        let tag = payload
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.bracket = Some(match self.tags.remove(&tag) {
            Some(tagged) => {
                restore_tag(&mut payload, tagged.client_tag);
                Bracket::One {
                    watcher: tagged.watcher,
                    gate_after: tagged.gate_after,
                    tag,
                    asked: tagged.asked,
                }
            }
            // untagged, or a tag the harness never made: everyone's
            None => Bracket::Everyone { joined: Vec::new() },
        });
        deliver(self.bracket_route(), payload)
    }

    fn history_done(&mut self, payload: Value) -> Outcome {
        let mut outcome = deliver(self.bracket_route(), payload);
        let Some(Bracket::One {
            watcher,
            gate_after,
            tag,
            asked,
        }) = self.bracket.take()
        else {
            return outcome;
        };
        let took = asked.elapsed().as_millis();
        self.trace(&format!(
            "replay done: watcher {watcher}, tag {tag}, {took} ms after it was asked"
        ));
        // the gate that was open when it attached, if it still is (again, if
        // it went out when the replay was late: the replay may have cleared it)
        let open = gate_after.and_then(|serial| {
            self.gate
                .as_ref()
                .filter(|gate| gate.serial == serial && !gate.answered)
        });
        if let Some(gate) = open {
            outcome.deliveries.push(Delivery {
                to: Route::Only(watcher),
                payload: gate.request.clone(),
            });
            let (name, serial) = (gate.name, gate.serial);
            self.trace(&format!(
                "gate given: watcher {watcher}, `{name}` {serial}, after its replay"
            ));
        }
        outcome
    }

    /// the approval `ask`, if it is the open one and not yet answered
    fn open_approval(&mut self, ask: &str) -> Result<&mut Gate, String> {
        let unknown = || format!("no approval {ask} in this session");
        let serial: u64 = ask.parse().map_err(|_| unknown())?;
        let gate = self.gate.as_mut().ok_or_else(unknown)?;
        if serial < gate.serial {
            return Err(format!(
                "the approval {ask} is over: the session has asked again since"
            ));
        }
        if serial > gate.serial || gate.name != "approve" {
            return Err(unknown());
        }
        if gate.answered {
            return Err(format!("the approval {ask} was already answered"));
        }
        Ok(gate)
    }

    fn gate_request(&mut self, mut payload: Value, request: &GateRequest) -> Outcome {
        self.gates_seen += 1;
        let name = gate_name(request);
        if matches!(name, "approve" | "reply") {
            // the ask id: the serial a push announces it by, and `decide` takes
            payload["ask"] = Value::String(self.gates_seen.to_string());
        }
        if name == "prompt" {
            // a prompt before any hello: MICA didn't restart after all
            self.restarting = false;
            // the turn is over: a call whose result never came is too
            self.close_calls();
        }
        if name == "approve" {
            // a yes counts for the approval it answered, and no later one
            self.last_approval = Some(self.gates_seen);
        }
        let mut gate = Gate {
            serial: self.gates_seen,
            name,
            request: payload.clone(),
            subject: match request {
                GateRequest::Approve { command, .. } => Some(command.clone()),
                _ => None,
            },
            call_id: match request {
                GateRequest::Approve { call_id, .. } => call_id.clone(),
                _ => None,
            },
            read_pass: match request {
                GateRequest::Approve { read_pass_host, .. } => read_pass_host.clone(),
                _ => None,
            },
            choices: match request {
                GateRequest::Approve { choices, .. } => choices.clone(),
                _ => Vec::new(),
            },
            default: match request {
                GateRequest::Approve { default, .. } => default.clone(),
                _ => None,
            },
            answered: false,
            owner: None,
        };
        let mut outcome = Outcome::default();
        if name == "shell" {
            match self.submitter {
                // a `$` line runs on its submitter's front end, and nowhere else
                Some(submitter) => gate.owner = Some(submitter),
                None => {
                    // its submitter has gone: nothing runs (MICA says so)
                    gate.answered = true;
                    outcome.to_instance.push(json!({"type":"eof"}).to_string());
                    self.gate = Some(gate);
                    return outcome;
                }
            }
        }
        outcome.deliveries.push(Delivery {
            to: gate.route(),
            payload,
        });
        self.gate = Some(gate);
        outcome
    }

    /// a watcher's `replay` or `replay-more`: re-tagged with the harness's own
    fn replay_request(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String> {
        let kind = type_of(payload).unwrap_or_default();
        serde_json::from_value::<Request>(payload.clone())
            .map_err(|err| format!("not a valid `{kind}` request: {err}"))?;
        let client_tag = payload
            .get("tag")
            .and_then(Value::as_str)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned);
        let tag = self.new_tag(Tagged {
            watcher: from,
            client_tag,
            gate_after: None,
            asked: Instant::now(),
            wait_until: None,
        });
        let mut line = payload.clone();
        line["tag"] = Value::String(tag);
        Ok(Forward {
            line: Some(line.to_string()),
            resolved: None,
            deliveries: vec![],
        })
    }
}

impl Runtime for Agent {
    /// a `/restart` is under way: MICA's next hello ends it
    fn restarting(&self) -> bool {
        self.restarting
    }

    fn close_gate(&mut self) -> Option<(String, Route)> {
        self.open_gate().map(|gate| {
            gate.answered = true;
            (gate.name.to_owned(), gate.route())
        })
    }

    fn output(&mut self, payload: Value) -> Outcome {
        let kind = type_of(&payload).unwrap_or_default().to_owned();
        if !matches!(kind.as_str(), "history-begin" | "history" | "history-done") {
            self.stamp_output(LocalTime::now());
        }
        if kind == "hello" {
            // a MICA that says hello again voids any yes it was given, and
            // any call it had open
            self.last_approval = None;
            self.close_calls();
        }
        if kind == "hello" && self.restarting {
            // MICA re-executed: what the old process said is over
            self.restarting = false;
            self.tags.clear();
            self.bracket = None;
            self.gate = None;
            self.submitter = None;
        }
        match kind.as_str() {
            "history-begin" => return self.history_begin(payload),
            "history-done" => return self.history_done(payload),
            "history" => return deliver(self.bracket_route(), payload),
            gate if GATE_TYPES.contains(&gate) => {
                match serde_json::from_value::<GateRequest>(payload.clone()) {
                    Ok(request) => return self.gate_request(payload, &request),
                    Err(err) => tracing::warn!(
                        "protocol skew: can't decode a `{gate}` gate line from MICA: {err}"
                    ),
                }
            }
            "tool-banner" | "tool-result" => self.track_call(&kind, &payload),
            _ => {}
        }
        if let Some(&last) = LAST_VALUE_TYPES.iter().find(|&&last| last == kind) {
            self.last_values.insert(last, payload.clone());
        }
        deliver(Route::All, payload)
    }

    fn input(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String> {
        if is_interrupt(payload) {
            // ⌃C: answers whatever gate is open, or cuts short the running turn
            let resolved = self.open_gate().map(|gate| {
                gate.answered = true;
                (gate.name.to_owned(), gate.route())
            });
            return Ok(Forward {
                line: Some(line_of(payload)),
                resolved,
                deliveries: vec![],
            });
        }
        let Some(kind) = type_of(payload) else {
            return Err(
                "an agent input is a MicroProtocol line: an object with a `type`, or \"interrupt\""
                    .into(),
            );
        };
        if REPLAY_TYPES.contains(&kind) {
            return self.replay_request(from, payload);
        }
        if from != HARNESS_INPUT && HARNESS_ONLY_TYPES.contains(&kind) {
            return Err(format!("a `{kind}` line is the harness's own: a watcher can't send it"));
        }
        let stripped;
        let payload = if from != HARNESS_INPUT && kind == "line" {
            let mut line = payload.as_object().cloned().unwrap_or_default();
            drop_harness_fields(&mut line);
            stripped = Value::Object(line);
            &stripped
        } else {
            payload
        };
        if kind == "unpause" && !self.mica_offers(HELLO_FEATURE_UNPAUSE) {
            return Err(
                "this agent's MICA is too old to wake; send it a message or restart it".into(),
            );
        }
        // an older MICA fails to decode the `pause` answer (fx-microprotocol's
        // `docs/pause.md`): never forwarded to one whose `hello` doesn't name it
        if kind == "pause" && !self.mica_offers(HELLO_FEATURE_PAUSE) {
            return Err("this agent's MICA is too old to put to sleep this way".into());
        }
        if !REPLY_TYPES.contains(&kind) {
            // not a gate reply: a newer MICA's addition, passed through
            // untouched
            return Ok(Forward {
                line: Some(line_of(payload)),
                resolved: None,
                deliveries: vec![],
            });
        }
        let reply: GateReply = serde_json::from_value(payload.clone())
            .map_err(|err| format!("not a valid `{kind}` reply: {err}"))?;
        let gate = match self.gate.as_mut() {
            None => return Err(format!("no gate is open for this `{kind}`")),
            Some(gate) if gate.answered => {
                return Err(format!("the `{}` gate was already answered", gate.name))
            }
            // ⌃C is anyone's; running the line is its submitter's alone
            Some(gate)
                if gate.owner.is_some_and(|owner| owner != from)
                    && reply != GateReply::Interrupted =>
            {
                return Err(format!(
                    "the `{}` gate is for the watcher who submitted its line",
                    gate.name
                ))
            }
            Some(gate) => gate,
        };
        if !answers(&reply, gate.name) {
            return Err(format!(
                "a `{kind}` doesn't answer the open `{}` gate",
                gate.name
            ));
        }
        gate.answered = true;
        if gate.name == "prompt" && !matches!(reply, GateReply::Pause | GateReply::Unpause) {
            self.submitter = Some(from);
        }
        let resolved = Some((gate.name.to_owned(), gate.route()));
        if let GateReply::Line { text, .. } = &reply {
            self.restarting = is_restart(text);
        }
        Ok(Forward {
            line: Some(line_of(&recapped(payload, &reply))),
            resolved,
            deliveries: vec![],
        })
    }

    fn asking(&self) -> Option<Asked> {
        let gate = self.gate.as_ref().filter(|gate| !gate.answered)?;
        matches!(gate.name, "approve" | "reply").then(|| Asked {
            id: gate.serial.to_string(),
            subject: gate.subject.clone(),
            five_minutes: gate.five_minutes(),
            call_id: gate.call_id.clone(),
            pass_host: gate.read_pass.clone(),
            choices: gate.choices.iter().map(|choice| choice.id.clone()).collect(),
            default: gate.default.clone(),
        })
    }

    fn decide(&mut self, ask: &str, decision: Decision) -> Result<Forward, String> {
        let gate = self.open_approval(ask)?;
        if decision == Decision::ReadPass && gate.read_pass.is_none() {
            return Err(format!(
                "the approval {ask} offers no read pass: answer approve or deny"
            ));
        }
        // 110913: `5` at a gate that opens no pass approves that call alone,
        // as MICA's own prompt does; the hub reports it as `approve`
        let decision = if decision == Decision::FiveMinutes && !gate.five_minutes() {
            Decision::Approve
        } else {
            decision
        };
        gate.answered = true;
        let resolved = Some((gate.name.to_owned(), gate.route()));
        Ok(Forward {
            line: Some(json!({"type":"decision","answer":decision.answer()}).to_string()),
            resolved,
            deliveries: vec![],
        })
    }

    fn last_approval(&self) -> Option<String> {
        self.last_approval.map(|serial| serial.to_string())
    }

    fn choose(&mut self, ask: &str, choice: &str) -> Result<Forward, String> {
        let gate = self.open_approval(ask)?;
        if !gate.choices.iter().any(|offered| offered.id == choice) {
            return Err(format!("the approval {ask} offers no choice {choice:?}"));
        }
        gate.answered = true;
        Ok(Forward {
            line: Some(json!({"type":"decision","answer":choice}).to_string()),
            resolved: Some((gate.name.to_owned(), gate.route())),
            deliveries: vec![],
        })
    }

    fn due(&mut self, now: Instant) -> Vec<Delivery> {
        let late: Vec<(String, ClientId, Option<u64>)> = self
            .tags
            .iter_mut()
            .filter(|(_, tagged)| tagged.wait_until.is_some_and(|at| now >= at))
            .map(|(tag, tagged)| {
                tagged.wait_until = None;
                (tag.clone(), tagged.watcher, tagged.gate_after)
            })
            .collect();
        let mut deliveries = Vec::new();
        for (tag, watcher, serial) in late {
            let open = serial.and_then(|serial| {
                self.gate
                    .as_ref()
                    .filter(|gate| gate.serial == serial && !gate.answered)
            });
            let Some(gate) = open else {
                self.trace(&format!(
                    "replay late: watcher {watcher}, tag {tag}; its gate is over"
                ));
                continue;
            };
            deliveries.push(Delivery {
                to: Route::Only(watcher),
                payload: gate.request.clone(),
            });
            let (name, serial) = (gate.name, gate.serial);
            self.trace(&format!(
                "replay late: watcher {watcher}, tag {tag}; gate given without it: `{name}` {serial}"
            ));
        }
        deliveries
    }

    fn deadline(&self) -> Option<Instant> {
        self.tags
            .values()
            .filter_map(|tagged| tagged.wait_until)
            .min()
    }

    fn attached(&mut self, watcher: ClientId) -> Catchup {
        let now = Instant::now();
        if let Some(Bracket::Everyone { joined }) = &mut self.bracket {
            // the rest of a replay begun before it came would be a fragment
            joined.push(watcher);
        }
        let mut catchup = Catchup {
            to_watcher: self.last_values_in_order(),
            to_instance: Vec::new(),
        };
        let open = self
            .gate
            .as_ref()
            .filter(|gate| !gate.answered && gate.owner.is_none());
        let serial = open.map(|gate| gate.serial);
        if self.restarting || !self.last_values.contains_key("hello") {
            // MICA hasn't said hello (or will say it again): its `start` bracket will reach this
            // watcher, and no replay can clear the gate
            catchup
                .to_watcher
                .extend(open.map(|gate| gate.request.clone()));
            let given = open.map_or_else(
                || "no gate open".to_owned(),
                |gate| format!("gate given at once: `{}` {}", gate.name, gate.serial),
            );
            self.trace(&format!(
                "attached: watcher {watcher}, no replay (MICA starting); {given}"
            ));
            return catchup;
        }
        let waiting = open.map_or_else(
            || "no gate open".to_owned(),
            |gate| format!("`{}` {} waits for it", gate.name, gate.serial),
        );
        // its replay first, then the gate, so the replay doesn't clear it
        let tag = self.new_tag(Tagged {
            watcher,
            client_tag: None,
            gate_after: serial,
            asked: now,
            wait_until: serial.map(|_| now + GATE_WAIT),
        });
        catchup
            .to_instance
            .push(json!({"type":"replay","tag":tag}).to_string());
        self.trace(&format!(
            "attached: watcher {watcher}, replay asked, tag {tag}; {waiting}"
        ));
        catchup
    }

    fn detached(&mut self, watcher: ClientId) -> Vec<String> {
        // its replay may still come, and goes to no one else; its gate is no
        // one's to give
        for tagged in self
            .tags
            .values_mut()
            .filter(|tagged| tagged.watcher == watcher)
        {
            tagged.wait_until = None;
        }
        if let Some(Bracket::Everyone { joined }) = &mut self.bracket {
            joined.retain(|&joined| joined != watcher);
        }
        if self.submitter == Some(watcher) {
            self.submitter = None;
        }
        match self.open_gate() {
            Some(gate) if gate.owner == Some(watcher) => {
                // its `$` line can't run anywhere else
                gate.answered = true;
                vec![json!({"type":"eof"}).to_string()]
            }
            _ => Vec::new(),
        }
    }

    /// `state` (`working`, `paused`, `idle`, `waiting`, `approval`; absent
    /// while MICA starts up), MICA's
    /// `activity` and its `step` (`compacting`), the open `gate`, and the conversation (`title`, its short
    /// ID; `conversation`, its stamp), `provider` and `cwd`, as last told;
    /// `usage_limits`, the last `provider-changed`'s flag when it is a bool;
    /// `emergency` (when true) and `emergency_provider`, as it last said;
    /// `progress`, the agent's own progress as MICA last sent it
    /// (`agent-progress`'s object, passed on undecoded; none once cleared);
    /// `pending` (`command` and `ask`) while an approval is open and
    /// unanswered; `tool` (only `true`) while a tool call is open and the
    /// state is `working`; `output_at`, the minute of MICA's last output line (a
    /// history replay isn't output). Its free text is clipped (`one_line`),
    /// so one huge or many-line value can't swell a client's row; a key or a
    /// path (`conversation`, `cwd`) is never rewritten, only left out when
    /// too long to be real (`fits`); the events to the watchers stay whole
    fn summary(&self) -> Option<Value> {
        let told = |kind: &str, field: &str| {
            self.last_values
                .get(kind)
                .and_then(|line| line.get(field))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        };
        let activity = told("title", "activity");
        let gate = self
            .gate
            .as_ref()
            .filter(|gate| !gate.answered)
            .map(|gate| gate.name);
        let state = match (activity, gate) {
            // an unanswered approval or question decides first: MICA's
            // title stays `working` while its gate is open
            (_, Some("approve")) => Some("approval"),
            (_, Some("reply")) => Some("waiting"),
            (Some("idle"), _) => Some("idle"),
            (Some("away"), _) => Some("paused"),
            (Some("question"), _) => Some("waiting"),
            (Some("approval"), _) => Some("approval"),
            // `working`, or an activity newer than this harness: MICA is up
            (Some(_), _) => Some("working"),
            // before MICA's first title: its open gate
            (None, Some("prompt")) => Some("idle"),
            (None, Some(_)) => Some("working"),
            // none either: MICA is starting up, and nothing is known yet
            (None, None) => None,
        };
        // a usage limit stopped it, and it is at its prompt: below an open
        // approval or question (the cold gate on the lift is an approval)
        let limit = self.limit();
        let state = match state {
            Some("idle") if limit.is_some() => Some("limited"),
            state => state,
        };
        let mut summary = serde_json::Map::new();
        let fields = [
            ("state", state.map(str::to_owned)),
            ("activity", activity.map(one_line)),
            // what MICA is doing beyond its activity (`compacting`), from
            // its `title`; a token, so left out when too long to be real
            ("step", told("title", "step").and_then(|step| fits(step, SUMMARY_TEXT_MAX))),
            ("gate", gate.map(str::to_owned)),
            ("title", told("conversation-changed", "id").map(one_line)),
            (
                "conversation",
                told("conversation-changed", "stamp")
                    .and_then(|stamp| fits(stamp, SUMMARY_TEXT_MAX)),
            ),
            ("provider", told("provider-changed", "name").map(one_line)),
            // the tier as MICA resolved it (an older one sends none)
            (
                "tier",
                told("provider-changed", "tier").and_then(|tier| fits(tier, SUMMARY_TEXT_MAX)),
            ),
            // the provider's name for people and the model MICA runs (an
            // older one sends neither); left out when too long to be real
            (
                "provider_display_name",
                told("provider-changed", "display_name")
                    .and_then(|name| fits(name, SUMMARY_TEXT_MAX)),
            ),
            (
                "model",
                told("provider-changed", "model").and_then(|model| fits(model, SUMMARY_TEXT_MAX)),
            ),
            // the account's name MICA runs under (an older one, or a
            // provider with no accounts, sends none): untrusted text, so
            // kept only when it is a valid account name
            // (`claude_accounts::is_valid_name`), else left out
            (
                "account",
                told("provider-changed", "account")
                    .filter(|account| claude_accounts::is_valid_name(account))
                    .map(str::to_owned),
            ),
            (
                "cwd",
                told("cwd-changed", "cwd").and_then(|cwd| fits(cwd, SUMMARY_PATH_MAX)),
            ),
            (
                "home",
                told("cwd-changed", "home").and_then(|home| fits(home, SUMMARY_PATH_MAX)),
            ),
        ];
        for (name, value) in fields {
            if let Some(value) = value {
                summary.insert(name.into(), value.into());
            }
        }
        // whether the provider reports the account's usage (`true`, a
        // subscription; `false`, an API key), as the last `provider-changed`
        // said; absent when it said nothing (an older MICA): the pacer reads it
        let usage_limits = self
            .last_values
            .get("provider-changed")
            .and_then(|line| line.get("usage_limits"))
            .and_then(Value::as_bool);
        if let Some(usage_limits) = usage_limits {
            summary.insert("usage_limits".into(), usage_limits.into());
        }
        // on the emergency provider now (only when true), and the one its
        // microspace names (absent when none: the feature is off for it), as
        // the last `provider-changed` said (microprotocol's
        // `docs/emergency-provider.md`)
        let emergency = self
            .last_values
            .get("provider-changed")
            .and_then(|line| line.get("emergency"))
            .and_then(Value::as_bool);
        if emergency == Some(true) {
            summary.insert("emergency".into(), true.into());
        }
        if let Some(provider) = told("provider-changed", "emergency_provider") {
            summary.insert("emergency_provider".into(), one_line(provider).into());
        }
        // waiting on a tool call rather than the model: an open approval or
        // question has decided the state already, so its look wins
        if state == Some("working") && !self.calls.is_empty() {
            summary.insert("tool".into(), true.into());
            if let Some(open) = self.open_call() {
                summary.insert("open_call".into(), open);
            }
        }
        let progress = self
            .last_values
            .get("agent-progress")
            .and_then(|line| line.get("progress"))
            .filter(|progress| progress.is_object());
        if let Some(progress) = progress {
            let mut progress = progress.clone();
            if let Some(label) = progress.get_mut("label") {
                if let Some(text) = label.as_str() {
                    *label = one_line(text).into();
                }
            }
            summary.insert("progress".into(), progress);
        }
        let pending = self
            .gate
            .as_ref()
            .filter(|gate| !gate.answered && gate.name == "approve");
        if let Some(gate) = pending {
            summary.insert("pending".into(), {
                let mut pending = json!({
                    "command": one_line(gate.subject.as_deref().unwrap_or_default()),
                    "ask": gate.serial.to_string(),
                });
                if !gate.choices.is_empty() {
                    pending["choices"] = json!(gate.choices);
                }
                if let Some(default) = &gate.default {
                    pending["default"] = default.as_str().into();
                }
                pending
            });
        }
        if let Some(at) = &self.output_at {
            summary.insert("output_at".into(), at.as_str().into());
        }
        if state == Some("paused") && self.mica_offers(HELLO_FEATURE_UNPAUSE) {
            summary.insert("can_unpause".into(), true.into());
        }
        // `/stay-awake` and `/allow-sleep` are MICA's own; the viewers offer
        // the toggle only for a MICA that names the feature
        if self.mica_offers(HELLO_FEATURE_STAY_AWAKE) {
            summary.insert("can_stay_awake".into(), true.into());
        }
        if let Some(limit) = limit.filter(|_| state == Some("limited")) {
            summary.insert(
                "limit".into(),
                serde_json::to_value(LimitSummary::from(&limit)).expect("plain data"),
            );
        }
        Some(Value::Object(summary))
    }
}

/// the most characters of a summary's one-line text (`one_line`)
pub const SUMMARY_TEXT_MAX: usize = 200;

/// the most characters of a summary's `cwd` (macOS's `PATH_MAX`, so a real
/// path is never left out)
pub const SUMMARY_PATH_MAX: usize = 1024;

/// text for one row of a list: each run of whitespace (newlines too) made one
/// space, the ends trimmed, and cut to `SUMMARY_TEXT_MAX` characters
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&line, SUMMARY_TEXT_MAX)
}

/// a key or a path whole, or none (unknown) when it is longer than `max`
/// characters: a client matches or opens it, so a cut one would be wrong
pub fn fits(text: &str, max: usize) -> Option<String> {
    (text.chars().count() <= max).then(|| text.to_owned())
}

/// `text` cut to `max` characters, the last of them `…` when it was longer
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max - 1).collect();
    format!("{kept}…")
}

impl Agent {
    /// whether MICA's last `hello` names the feature
    fn mica_offers(&self, feature: &str) -> bool {
        self.last_values
            .get("hello")
            .and_then(|hello| hello.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|named| named == feature))
    }

    /// remember an output line's time, to the minute (RFC 3339, the Mac's
    /// local offset)
    fn stamp_output(&mut self, now: LocalTime) {
        self.output_at = Some(LocalTime { second: 0, ..now }.iso_seconds());
    }

    /// a `tool-banner` opens a call, a `tool-result` closes it, by `call`
    fn track_call(&mut self, kind: &str, payload: &Value) {
        let call = payload
            .get("call")
            .and_then(Value::as_str)
            .filter(|call| !call.is_empty());
        match (kind, call) {
            ("tool-banner", Some(call))
                if self.calls.len() < MAX_OPEN_CALLS && !self.calls.iter().any(|(open, _)| open == call) =>
            {
                // shown only with a name of lower-case letters, digits and hyphens, and an id
                // that fits: a client matches the id to a transcript row, so a cut one is wrong
                let name = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .filter(|name| {
                        !name.is_empty()
                            && name.chars().count() <= SUMMARY_TEXT_MAX
                            && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    })
                    .filter(|_| call.chars().count() <= SUMMARY_TEXT_MAX)
                    .map(str::to_owned);
                self.calls.push((call.to_owned(), name));
            }
            ("tool-result", Some(call)) => {
                self.calls.retain(|(open, _)| open != call);
            }
            _ => {}
        }
    }

    /// the oldest open call with a valid name and id, for the summary's `open_call`: its `tool`,
    /// its `call` and, when others are open (named or not), how many in `more`; none when no
    /// open call can be shown
    fn open_call(&self) -> Option<Value> {
        let (call, name) = self.calls.iter().find_map(|(call, name)| Some((call, name.as_ref()?)))?;
        let mut open = serde_json::Map::new();
        open.insert("tool".into(), name.clone().into());
        open.insert("call".into(), call.clone().into());
        if self.calls.len() > 1 {
            open.insert("more".into(), (self.calls.len() - 1).into());
        }
        Some(Value::Object(open))
    }

    /// no tool call is open any more
    fn close_calls(&mut self) {
        self.calls.clear();
    }

    /// MICA's usage limit, from its last `limit` event (the bare form, or
    /// none yet, is no limit)
    fn limit(&self) -> Option<Limit> {
        let limit = self.last_values.get("limit")?.get("limit")?;
        serde_json::from_value(limit.clone()).ok()
    }

    fn last_values_in_order(&self) -> Vec<Value> {
        LAST_VALUE_TYPES
            .iter()
            .filter_map(|kind| self.last_values.get(kind).cloned())
            .collect()
    }
}

fn deliver(to: Route, payload: Value) -> Outcome {
    Outcome {
        deliveries: vec![Delivery { to, payload }],
        to_instance: Vec::new(),
    }
}

/// a bracket's tag as its watcher sent it, or none
fn restore_tag(payload: &mut Value, client_tag: Option<String>) {
    if let Some(fields) = payload.as_object_mut() {
        match client_tag {
            Some(tag) => fields.insert("tag".into(), Value::String(tag)),
            None => fields.remove("tag"),
        };
    }
}

fn type_of(payload: &Value) -> Option<&str> {
    payload.get("type").and_then(Value::as_str)
}

/// whether a prompt line is the `/restart` command
fn is_restart(text: &str) -> bool {
    let text = text.trim_start();
    text.strip_prefix("/restart")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// the bare word `interrupt`, or its typed form
pub fn is_interrupt(payload: &Value) -> bool {
    payload.as_str() == Some("interrupt") || type_of(payload) == Some("interrupt")
}

/// the line as MICA reads it: the bare word stays bare, an object goes as sent
fn line_of(payload: &Value) -> String {
    match payload.as_str() {
        Some(word) => word.to_owned(),
        None => payload.to_string(),
    }
}

fn gate_name(request: &GateRequest) -> &'static str {
    match request {
        GateRequest::Prompt { .. } => "prompt",
        GateRequest::Approve { .. } => "approve",
        GateRequest::Reply { .. } => "reply",
        GateRequest::Shell { .. } => "shell",
    }
}

/// a `line`'s editor context with the cap applied again, as mitp's spec
/// asks of the harness (docs/editor-context.md); the payload untouched when
/// the cap changes nothing, its other fields always
fn recapped(payload: &Value, reply: &GateReply) -> Value {
    let GateReply::Line {
        editor_context: Some(context),
        ..
    } = reply
    else {
        return payload.clone();
    };
    let capped = context.clone().capped();
    if &capped == context {
        return payload.clone();
    }
    let mut payload = payload.clone();
    payload["editor_context"] = serde_json::to_value(capped).expect("plain data");
    payload
}

/// whether `reply` answers the gate `gate` (docs/protocol.md in fx-microharness)
fn answers(reply: &GateReply, gate: &str) -> bool {
    match reply {
        GateReply::Interrupted => true,
        GateReply::Line { .. } | GateReply::Pause | GateReply::Unpause | GateReply::Quit => {
            gate == "prompt"
        }
        GateReply::Decision { .. } => gate == "approve",
        GateReply::Answer { .. } => gate == "reply",
        GateReply::Shell { .. } | GateReply::Eof => gate == "shell",
    }
}

#[cfg(test)]
mod tests;
