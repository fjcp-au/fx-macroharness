//! What every session kind gives the hub: the seam between the kind-blind
//! registry (ids, locations, watchers, fan-out) and a kind's own traffic.
//! The hub relays; a kind's runtime reads the traffic going by and decides
//! the few things only it can: who gets a line, whether an input is allowed
//! now, and what a late watcher needs.

use std::path::{Path, PathBuf};

use microprotocol_util::workdir;
use serde_json::Value;

use crate::wire::Decision;

/// a client of the harness: macroscope over stdio, isoscope over HTTP
pub type ClientId = u64;

/// the id a file session's conversation (MICA in file mode) has as one
/// more watcher of its view: no client has it (theirs start at 1), so a
/// frame tagged for it comes back to MICA, and a route to every watcher
/// includes it (docs/file-sessions.md)
pub const CONVERSATION: ClientId = 0;

/// who gets a line
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// every watcher
    All,
    /// one watcher only (a replay it asked for, a gate that is its alone)
    Only(ClientId),
    /// every watcher but these (watchers that joined partway through a
    /// replay meant for those already there)
    AllBut(Vec<ClientId>),
}

impl Route {
    pub fn includes(&self, watcher: ClientId) -> bool {
        match self {
            Route::All => true,
            Route::Only(only) => *only == watcher,
            Route::AllBut(left_out) => !left_out.contains(&watcher),
        }
    }
}

/// one line for watchers
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub to: Route,
    pub payload: Value,
}

/// what one line from the instance becomes
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    /// lines for watchers, in order
    pub deliveries: Vec<Delivery>,
    /// lines back to the instance (an answer the kind gives itself)
    pub to_instance: Vec<String>,
}

/// a watcher's input, accepted: what to write to the instance, and what
/// the watchers are told of it
#[derive(Debug, Clone, PartialEq)]
pub struct Forward {
    /// the line, without its newline; `None`: the input is the kind's alone
    pub line: Option<String>,
    /// the gate this input answered, if any, and who is told it is resolved
    pub resolved: Option<(String, Route)>,
    /// lines for watchers, sent after the line goes down
    pub deliveries: Vec<Delivery>,
}

/// what a watcher joining a running session gets
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catchup {
    /// lines for the new watcher alone, before any live traffic
    pub to_watcher: Vec<Value>,
    /// lines for the instance (a replay request)
    pub to_instance: Vec<String>,
}

/// the approval or question a session is waiting on, as a push names it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// the ask's id: unique to the session, and across harness runs, so an
    /// answer by it reaches that ask or none
    pub id: String,
    /// an approval's subject (`run-shell-unsandboxed: brew upgrade`)
    pub subject: Option<String>,
    /// an approval `decide` `five-minutes` may answer: one that offers no
    /// read pass and isn't a Chrome tool's
    pub five_minutes: bool,
    /// the id of the tool call an approval is for, when the gate carried
    /// one (`GateRequest::Approve.call_id`, mitp 5.19.0)
    pub call_id: Option<String>,
    /// the host an approval's read pass would cover (its request's
    /// `read_pass_host`), for the `approval`'s `pass_host` when `r` grants it
    pub pass_host: Option<String>,
    /// the ids of the gate's `choices` (none for a plain approval or a
    /// question); as a set they say which kind of gate it is
    pub choices: Vec<String>,
    /// with `choices`, the one the gate highlights, and the answer of a
    /// plain `y`
    pub default: Option<String>,
}

/// the directory a start payload's `cwd` names inside `root` (the session's
/// location, a `place` such as a microspace): refused when it is absolute,
/// climbs out, isn't a directory, or goes through a symlink (the no-follow
/// walk: `root` is a start folder, everything below it is walked)
pub fn start_dir(root: &Path, cwd: &str, place: &str) -> Result<PathBuf, String> {
    payload_dir("cwd", root, cwd, place)
}

/// the directory a start payload's `key` (`cwd`, `home`) names inside
/// `root`, checked as `start_dir` checks a `cwd`; the error names the key
pub fn payload_dir(key: &str, root: &Path, cwd: &str, place: &str) -> Result<PathBuf, String> {
    let outside = || format!("{key} {cwd:?} is outside the {place}");
    let relative = workdir::normalise(cwd).ok_or_else(outside)?;
    let dir = workdir::resolve(root, &relative);
    let below: std::path::PathBuf = Path::new(&relative)
        .components()
        .filter(|part| !matches!(part, std::path::Component::CurDir))
        .collect();
    let not_a_dir = || format!("{key} {cwd:?} is not a directory in the {place}");
    let opened = crate::walked::root(root).and_then(|top| top.open_rel(&below));
    match opened {
        Ok(_) => Ok(dir),
        Err(err) => match crate::walked::link_refused(&err) {
            Some(link) => Err(format!(
                "{key} {cwd:?} is outside the {place}: {} is a link (to {})",
                link.path.display(),
                link.target.display()
            )),
            None => Err(not_a_dir()),
        },
    }
}

/// one session kind's view of its own traffic
pub trait Runtime: Send {
    /// one line from the instance: where it goes (perhaps rewritten), and
    /// anything the kind answers itself
    fn output(&mut self, payload: Value) -> Outcome;
    /// one watcher's input: the line for the instance, or why it is refused
    fn input(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String>;
    /// a watcher attached to the running session (never called for the
    /// starter, who sees everything from the first line)
    fn attached(&mut self, watcher: ClientId) -> Catchup;
    /// a watcher left (detached, or dropped): lines for the instance
    fn detached(&mut self, watcher: ClientId) -> Vec<String>;
    /// after a `detached`: lines for the watchers that remain (a size
    /// controller's successor)
    fn handover(&mut self) -> Vec<Delivery> {
        vec![]
    }
    /// the session has started, with `starter` its first watcher: lines for
    /// it, sent after `started`
    fn started(&mut self, _starter: ClientId) -> Vec<Delivery> {
        vec![]
    }
    /// the session is ending: lines for the instance before its input
    /// closes (an editor's last save)
    fn closing(&mut self) -> Vec<String> {
        vec![]
    }
    /// the instance's input is closing for a restart: the open gate, if any,
    /// that it reads the end of its input as its answer to (its name, and
    /// who it was for), now answered
    fn close_gate(&mut self) -> Option<(String, Route)> {
        None
    }
    /// the instance is re-executing itself on the same pipes (an agent's
    /// `/restart`): nothing but its own input may reach it until its new
    /// hello
    fn restarting(&self) -> bool {
        false
    }
    /// what the session is doing, for a list that isn't attached (built
    /// from what the kind already keeps); `None`: nothing to say
    fn summary(&self) -> Option<Value> {
        None
    }
    /// the file moved to `path` (relative to its microspace's root), and a
    /// new process shows it: what the old one said is forgotten (a viewer's
    /// or an editor's; the rest have no file)
    fn moved(&mut self, _path: &str) {}
    /// the file moved to `path`, and the process can follow it itself:
    /// the line that tells it so (an editor's `editor-retarget`). `None`:
    /// it can't, and a new process shows the file (`moved`)
    fn retarget(&mut self, _path: &str) -> Option<String> {
        None
    }
    /// set or clear the session's paused label (a `label` request); false:
    /// this kind has none
    fn label_paused(&mut self, _paused: bool) -> bool {
        false
    }
    /// lines the clock makes due by `now` (an agent's open gate that waited
    /// too long for an attaching watcher's replay)
    fn due(&mut self, _now: std::time::Instant) -> Vec<Delivery> {
        vec![]
    }
    /// when `due` next has something to do
    fn deadline(&self) -> Option<std::time::Instant> {
        None
    }
    /// the open approval or question, if any
    fn asking(&self) -> Option<Asked> {
        None
    }
    /// approve or deny the approval `ask` (a `decide` request): refused
    /// unless it is the open one, so a late answer reaches nothing newer
    fn decide(&mut self, _ask: &str, _decision: Decision) -> Result<Forward, String> {
        Err("this session asks for no approvals".into())
    }
    /// answer the approval `ask` with one of its `choices` (mitp 6.6.0):
    /// refused unless it is the open one and offers that choice
    fn choose(&mut self, _ask: &str, _choice: &str) -> Result<Forward, String> {
        Err("this session asks for no approvals".into())
    }
    /// the ask id of the last approval opened since MICA's last hello: a
    /// watcher's `decide` yes counts for a `pacing-set` only while it is
    /// still this one (a newer approval, or a hello, voids it)
    fn last_approval(&self) -> Option<String> {
        None
    }
}
