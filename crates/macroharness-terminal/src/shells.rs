//! A folder session's shells (fx-microprotocol's docs/shells.md and
//! docs/agent-shells.md): the folder's conversation (its agent session) and
//! its terminal, side by side. The agent's toolbox holds the shells
//! (`agent-shells`, 122005; from MICA 3.74.0, the oldest MICA this harness
//! serves); maha relays them over the session's shell link (`linked`) and
//! runs no shell of its own.
//!
//! - **The terminals:** each shell has a headless emulator and a size
//!   controller, as a terminal session has (`terminal::Terminal`); its bytes
//!   go to every watcher (`shell-output`), each command's start and end as
//!   `shell-command` and `shell-done`, and a late watcher gets each shell's
//!   size and a redraw
//! - **The summary's shells** (`summary`): each one as the toolbox last told
//!   it, with its worker id; each change changes the summary, which the hub
//!   coalesces
//! - **The human's lines:** a watcher's `$` or `$$` line names the shell it
//!   runs in (`choose`); MICA's `shell` gate for it goes down the link, to
//!   shell `1` when the line named none; a remote client's line never runs
//!   in `!`
//! - **The agent's own commands** (`shell-run`, `shell-wait`,
//!   `shell-interrupt`) are the toolbox's: one that still reaches maha is
//!   refused `failed` (`refuse_call`)
//! - **Ending:** the shells end with the toolbox, at the link's end

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use microprotocol::shell::{self as wire, Refusal, ShellInfo, WatcherInput};
use microprotocol::ui_events::{GateReply, Request};
use microprotocol_util::workdir;
use serde_json::Value;

use macroharness_wire::kind::{ClientId, Delivery, Route};

/// what one step of the shells' traffic gives the hub to send
#[derive(Debug, Default)]
pub struct Told {
    /// lines for MICA
    pub to_mica: Vec<String>,
    /// frames for the watchers
    pub to_watchers: Vec<Delivery>,
    /// said to every watcher as a `diagnostic`
    pub notes: Vec<String>,
    /// the worker ids of the shells that wrote output (for the output ticks)
    pub wrote: Vec<String>,
    /// lines down the shell link, to the agent's toolbox (`linked`)
    pub to_link: Vec<String>,
}

impl Told {
    fn mica(&mut self, request: &Request) {
        self.to_mica
            .push(serde_json::to_string(request).expect("a request is JSON"));
    }

    /// nothing ran for MICA's `shell` gate
    fn eof(&mut self) {
        self.to_mica
            .push(serde_json::to_string(&GateReply::Eof).expect("a reply is JSON"));
    }

    fn all(&mut self, payload: Value) {
        self.to_watchers.push(Delivery {
            to: Route::All,
            payload,
        });
    }
}

/// the detail of a refused `shell-run`, `shell-wait` or `shell-interrupt`
pub const REFUSED: &str = "the agent's toolbox holds its shells (MICA 3.74.0 or later)";

fn named(name: &str, mut payload: Value) -> Value {
    let kind = match payload["type"].as_str() {
        Some("size") => "shell-size",
        Some("output") => "shell-output",
        _ => return payload,
    };
    payload["type"] = kind.into();
    payload["shell"] = name.into();
    payload
}

/// the order shells are listed in: `1`, `2`, ..., then `!`
fn order(name: &str) -> (bool, &str) {
    (name == wire::UNSANDBOXED, name)
}

/// the most `$` lines held for their gates: past it the oldest go (a line
/// MICA never gated, say one unqueued)
const MOST_PENDING: usize = 64;

/// a watcher's `$` or `$$` line on its way to MICA, waiting for the `shell`
/// gate it makes: the shell its `line` named, and whether a remote client
/// sent it (item 204959: a line's choice is its own, never a later line's)
struct Pending {
    command: String,
    shared: bool,
    shell: Option<String>,
    remote: bool,
}

impl Pending {
    /// the `$` or `$$` line's gate, as MICA reads it (entry.rs); `None`
    /// for any other line
    fn of(text: &str, shell: Option<&str>, remote: bool) -> Option<Self> {
        let (rest, shared) = match text.strip_prefix("$$") {
            Some(rest) => (rest, true),
            None => (text.strip_prefix('$')?, false),
        };
        Some(Self {
            command: rest.trim().to_owned(),
            shared,
            shell: shell.map(str::to_owned),
            remote,
        })
    }
}

/// a folder session's shells
pub struct Shells {
    /// the microspace root, as given and as the shells report it
    root: PathBuf,
    real_root: PathBuf,
    ids: u64,
    /// the watchers, the most recently active last: the last controls a
    /// new shell's size when none is open
    recent: Vec<ClientId>,
    /// the watchers' `$` and `$$` lines not yet gated, oldest first
    pending: VecDeque<Pending>,
    /// the shells the toolbox holds, fed from the shell link
    link: linked::Linked,
}

impl Shells {
    pub fn new(root: &Path, starter: Option<ClientId>) -> Self {
        Self {
            root: root.into(),
            real_root: root.canonicalize().unwrap_or_else(|_| root.into()),
            ids: 0,
            recent: starter.into_iter().collect(),
            pending: VecDeque::new(),
            link: linked::Linked::default(),
        }
    }

    /// the summary's `shells`, in order
    pub fn summary(&self) -> Vec<ShellInfo> {
        self.link.summary()
    }

    /// a watcher's `line` (`remote`: from a remote client): a `$` or `$$`
    /// one runs in the shell it names when MICA's gate for it comes
    pub fn choose(&mut self, line: &Value, remote: bool) {
        let text = line.get("text").and_then(Value::as_str).unwrap_or_default();
        let shell = line.get("shell").and_then(Value::as_str);
        if let Some(pending) = Pending::of(text, shell, remote) {
            if self.pending.len() == MOST_PENDING {
                self.pending.pop_front();
            }
            self.pending.push_back(pending);
        }
    }

    /// the line MICA's gate is for: the oldest held with its command (those
    /// before it MICA never gated, so they go); `None` when none is
    fn gated(&mut self, command: &str, shared: bool) -> Option<Pending> {
        let at = self
            .pending
            .iter()
            .position(|line| line.command == command && line.shared == shared)?;
        self.pending.drain(..at);
        self.pending.pop_front()
    }

    fn new_id(&mut self) -> String {
        self.ids += 1;
        format!("h{}", self.ids)
    }

    /// MICA's `shell-run`, `shell-wait` or `shell-interrupt`: its toolbox
    /// answers them, so one that still comes here is refused `failed`
    pub fn refuse_call(&mut self, line: &Value) -> Told {
        let mut told = Told::default();
        let Some(call) = line.get("call").and_then(Value::as_str) else {
            told.notes.push("a shell call from the agent without its call".into());
            return told;
        };
        told.mica(&Request::ShellRefused {
            call: call.into(),
            reason: Refusal::Failed,
            detail: REFUSED.into(),
        });
        told
    }

    /// MICA's `shell` gate: the human's line, down the link to the shell it
    /// named (`1` when none, or for a gate no line of ours made, an on-idle
    /// line say)
    pub fn gate(&mut self, request: &Value) -> Told {
        let mut told = Told::default();
        let command = request["command"].as_str().unwrap_or_default().to_owned();
        let shared = request["shared"].as_bool().unwrap_or(false);
        let line = self.gated(command.trim(), shared);
        let remote = line.as_ref().is_some_and(|line| line.remote);
        let name = line
            .and_then(|line| line.shell)
            .unwrap_or_else(|| wire::FIRST.into());
        if remote && name == wire::UNSANDBOXED {
            told.notes
                .push(format!("a remote client's line can't run in shell {name}: the line didn't run"));
            told.eof();
            return told;
        }
        self.link_gate(name, command, shared)
    }

    /// whether the human's command for MICA's `shell` gate runs or waits:
    /// a watcher's ^C goes to its shell, not to MICA
    pub fn gate_shell(&self) -> Option<String> {
        self.link_gate_shell()
    }

    /// ^C to the shell running the gate's command
    pub fn interrupt_gate(&mut self) -> Option<Told> {
        self.link_interrupt_gate()
    }

    /// a watcher's frame (`shell-input`, `shell-resize`, `shell-take-control`,
    /// `shell-open`, `shell-close`, `shell-stop`), down the link
    pub fn input(&mut self, from: ClientId, payload: &Value) -> Result<Told, String> {
        let frame: WatcherInput = serde_json::from_value(payload.clone()).map_err(|err| {
            format!(
                "a shell's input is shell-input, shell-resize, shell-take-control, shell-open, \
                 shell-close or shell-stop ({err})"
            )
        })?;
        self.link_input(from, frame)
    }

    /// what a late watcher gets: each shell's size and a redraw
    pub fn catch_up(&mut self, watcher: ClientId) -> Vec<Value> {
        self.touch(watcher);
        self.link.catch_up(watcher)
    }

    /// `watcher` is the most recently active one
    fn touch(&mut self, watcher: ClientId) {
        self.recent.retain(|other| *other != watcher);
        self.recent.push(watcher);
    }

    /// a watcher left: it controls no shell's size now (`handover` tells
    /// who does)
    pub fn detached(&mut self, watcher: ClientId) {
        self.recent.retain(|other| *other != watcher);
        self.link.detached(watcher);
    }

    /// the size, told to every watcher, of each shell whose controller left
    /// and went to the most recently active watcher still attached
    pub fn handover(&mut self) -> Vec<Delivery> {
        self.link.handover()
    }
}

/// a directory a shell reported, as a result names it: inside the
/// microspace (`workdir` form), or the absolute path outside
fn place(real_root: &Path, root: &Path, cwd: &str) -> (Option<String>, Option<String>) {
    let dir = Path::new(cwd);
    let real = dir.canonicalize().unwrap_or_else(|_| dir.into());
    match workdir::relative(real_root, &real).or_else(|| workdir::relative(root, dir)) {
        Some(inside) => (Some(inside), None),
        None => (None, Some(cwd.to_owned())),
    }
}

mod linked;

#[cfg(test)]
mod tests;
