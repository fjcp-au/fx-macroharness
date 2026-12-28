//! The shells the agent's toolbox holds (122005; mitp's `docs/agent-shells.md`),
//! fed from the shell link.
//!
//! - **Up the link:** each shell gets a screen, a size controller and a
//!   worker id; its bytes, command rows and summary go to the watchers
//!   (`shell-output`, `shell-command`, `shell-done`, the summary's `shells`)
//! - **Down the link:** the watchers' frames (keys, sizes, opens, closes,
//!   stops) and the human's `$` and `$$` lines, after the hub's local-only
//!   gate for `!` (`hub::shells::host_shell`); the toolbox enforces the
//!   shell limit
//! - **The human's line:** MICA's `shell` gate is answered here, when the
//!   toolbox's `shell-done` for its id comes; `eof` when its shell closes,
//!   the toolbox resets, or the link ends
//! - **A reset** after the toolbox held shells (it restarted) is told to
//!   the watchers as a note: its shells were lost
//! - **The link's end** (MICA and its toolbox gone) closes every shell

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use microprotocol::shell::{self as wire, Origin, ShellInfo, Stdin, WatcherEvent};
use microprotocol::shell_link::{LinkDown, LinkUp};
use microprotocol::ui_events::GateReply;
use microprotocol::worker::WorkerStatus;
use serde_json::{json, Value};

use crate::terminal::{self, Terminal};
use macroharness_wire::kind::{ClientId, Delivery, Runtime};

use super::{named, order, place, Shells, Told};

/// whether terminal bytes draw anything: a printable byte or a line break outside the
/// escape sequences (CSI, OSC such as the toolbox's marks, and two-byte escapes)
fn shows_something(bytes: &[u8]) -> bool {
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        if byte != 0x1b {
            if byte >= 0x20 && byte != 0x7f || byte == b'\n' || byte == b'\r' {
                return true;
            }
            continue;
        }
        match bytes.get(at) {
            // a control sequence ends at its final byte
            Some(b'[') => {
                at += 1;
                while let Some(&next) = bytes.get(at) {
                    at += 1;
                    if (0x40..=0x7e).contains(&next) {
                        break;
                    }
                }
            }
            // an operating system command ends at BEL or ESC \
            Some(b']') => {
                at += 1;
                while let Some(&next) = bytes.get(at) {
                    at += 1;
                    if next == 0x07 {
                        break;
                    }
                    if next == 0x1b && bytes.get(at) == Some(&b'\\') {
                        at += 1;
                        break;
                    }
                }
            }
            Some(_) => at += 1,
            None => {}
        }
    }
    false
}

/// one shell the toolbox holds
pub(super) struct LinkedShell {
    pub(super) name: String,
    screen: Terminal,
    /// its summary, as the toolbox last told it
    info: ShellInfo,
    /// its worker id: the toolbox's when it gives one, else maha's own
    worker: String,
    /// its directory, absolute, as last seen (`shell-opened`, `shell-done`)
    cwd: String,
}

impl LinkedShell {
    fn named_all(&self, deliveries: Vec<Delivery>) -> Vec<Delivery> {
        deliveries
            .into_iter()
            .map(|delivery| Delivery {
                to: delivery.to,
                payload: named(&self.name, delivery.payload),
            })
            .collect()
    }

    pub(super) fn info(&self) -> ShellInfo {
        let mut info = self.info.clone();
        info.name = self.name.clone();
        info.worker = Some(self.worker.clone());
        info
    }
}

/// the human's line for MICA's `shell` gate, sent down as `shell-line`
struct Gate {
    id: String,
    shell: String,
    command: String,
    shared: bool,
    /// its shell's bytes from its `shell-command` to its `shell-done`
    output: Vec<u8>,
    running: bool,
}

/// the shells of a session whose toolbox holds them
#[derive(Default)]
pub(super) struct Linked {
    pub(super) shells: Vec<LinkedShell>,
    gate: Option<Gate>,
    reqs: u64,
}

impl Linked {
    fn shell(&mut self, name: &str) -> Option<&mut LinkedShell> {
        self.shells.iter_mut().find(|shell| shell.name == name)
    }

    /// the summary's `shells`, in order
    pub(super) fn summary(&self) -> Vec<ShellInfo> {
        self.shells.iter().map(LinkedShell::info).collect()
    }

    /// what a late watcher gets: each shell's size and a redraw
    pub(super) fn catch_up(&mut self, watcher: ClientId) -> Vec<Value> {
        let mut out = Vec::new();
        for shell in &mut self.shells {
            let catchup = shell.screen.attached(watcher);
            for payload in catchup.to_watcher {
                out.push(named(&shell.name, payload));
            }
        }
        out
    }

    /// a watcher left: it controls no shell's size now
    pub(super) fn detached(&mut self, watcher: ClientId) {
        for shell in &mut self.shells {
            shell.screen.detached(watcher);
        }
    }

    /// the size of each shell whose controller left, told to every watcher
    pub(super) fn handover(&mut self) -> Vec<Delivery> {
        let mut out = Vec::new();
        for shell in &mut self.shells {
            let deliveries = shell.screen.handover();
            out.extend(shell.named_all(deliveries));
        }
        out
    }

    /// the gate's line ran nowhere: `eof` to MICA
    fn drop_gate(&mut self, told: &mut Told) {
        if self.gate.take().is_some() {
            told.eof();
        }
    }
}

fn down(told: &mut Told, frame: &LinkDown) {
    told.to_link
        .push(serde_json::to_string(frame).expect("a link frame is JSON"));
}

/// a new shell's summary, until the toolbox tells one
fn idle_info(name: &str, sandboxed: bool, label: Option<String>) -> ShellInfo {
    ShellInfo {
        name: name.into(),
        sandboxed,
        busy: false,
        label,
        command: None,
        queued: None,
        uncollected: None,
        worker: None,
        status: Some(WorkerStatus::Idle),
    }
}

impl Shells {
    /// one frame up the link
    pub fn link_up(&mut self, line: &str) -> Told {
        let mut told = Told::default();
        let frame: LinkUp = match serde_json::from_str(line) {
            Ok(frame) => frame,
            Err(err) => {
                told.notes.push(format!(
                    "the agent's toolbox sent a shell frame this harness can't read: {err}"
                ));
                return told;
            }
        };
        let (real_root, root) = (self.real_root.clone(), self.root.clone());
        let recent = self.recent.clone();
        let link = &mut self.link;
        match frame {
            LinkUp::Reset => {
                if !link.shells.is_empty() {
                    told.notes.push(
                        "the agent's toolbox restarted: its shells were lost".to_owned(),
                    );
                }
                link.shells.clear();
                link.drop_gate(&mut told);
            }
            LinkUp::Opened {
                shell: name,
                cwd,
                sandboxed,
                label,
                ..
            } => {
                link.shells.retain(|shell| shell.name != name);
                let (size, controller) = match link.shells.first() {
                    Some(first) => (first.screen.size(), first.screen.controller()),
                    None => (terminal::DEFAULT_SIZE, recent.last().copied()),
                };
                let mut screen = Terminal::new(size);
                screen.set_controller(controller);
                screen.set_recent(recent);
                let shell = LinkedShell {
                    info: idle_info(&name, sandboxed, label),
                    name: name.clone(),
                    screen,
                    worker: macroharness_wire::workers::new_id(),
                    cwd,
                };
                told.to_watchers
                    .extend(shell.named_all(shell.screen.size_for_everyone()));
                // the toolbox's terminal takes the size the watchers see
                down(
                    &mut told,
                    &LinkDown::Resize {
                        shell: name,
                        rows: size.rows,
                        cols: size.cols,
                    },
                );
                link.shells.push(shell);
                link.shells
                    .sort_by(|a, b| order(&a.name).cmp(&order(&b.name)));
            }
            LinkUp::Output { shell: name, data } => {
                let Some(shell) = link.shells.iter_mut().find(|shell| shell.name == name) else {
                    return told;
                };
                shell.screen.output(json!({"type": "output", "data": data}));
                // only output that shows something ticks the shell's cog (042156): the marks
                // and other control sequences the toolbox sends draw nothing
                if STANDARD
                    .decode(&data)
                    .map_or(true, |bytes| shows_something(&bytes))
                {
                    told.wrote.push(shell.worker.clone());
                }
                if let Some(gate) = link
                    .gate
                    .as_mut()
                    .filter(|gate| gate.running && gate.shell == name)
                {
                    if let Ok(bytes) = STANDARD.decode(&data) {
                        gate.output.extend(bytes);
                    }
                }
                told.all(json!({"type": "shell-output", "shell": name, "data": data}));
            }
            LinkUp::Command {
                shell,
                id,
                command,
                origin,
                call,
            } => {
                if let Some(gate) = link.gate.as_mut().filter(|gate| gate.id == id) {
                    gate.running = true;
                }
                let row = WatcherEvent::Command {
                    shell,
                    id,
                    command,
                    origin,
                    call,
                };
                told.all(serde_json::to_value(row).expect("a shell frame is JSON"));
            }
            LinkUp::Done {
                shell: name,
                id,
                status,
                duration_ms,
                cwd,
            } => {
                let cwd = match (link.shell(&name), cwd) {
                    (Some(shell), Some(cwd)) => {
                        shell.cwd = cwd.clone();
                        Some(cwd)
                    }
                    (Some(shell), None) => Some(shell.cwd.clone()),
                    (None, cwd) => cwd,
                };
                let row = WatcherEvent::Done {
                    shell: name,
                    id: id.clone(),
                    status,
                    duration_ms,
                    cwd: cwd
                        .as_deref()
                        .and_then(|cwd| place(&real_root, &root, cwd).0),
                };
                told.all(serde_json::to_value(row).expect("a shell frame is JSON"));
                if link.gate.as_ref().is_some_and(|gate| gate.id == id) {
                    let gate = link.gate.take().expect("just checked");
                    told.to_mica
                        .push(gate_answer(&real_root, &root, gate, status, cwd.as_deref()));
                }
            }
            LinkUp::Info { shell: name, info } => {
                if let Some(shell) = link.shell(&name) {
                    if let Some(worker) = info.worker.clone() {
                        shell.worker = worker;
                    }
                    shell.info = info;
                }
            }
            LinkUp::Closed {
                shell: name,
                status,
            } => {
                let before = link.shells.len();
                link.shells.retain(|shell| shell.name != name);
                if link.shells.len() < before {
                    let how =
                        status.map_or_else(String::new, |status| format!(" (status {status})"));
                    told.notes.push(format!("shell {name} ended{how}"));
                }
                if link.gate.as_ref().is_some_and(|gate| gate.shell == name) {
                    link.drop_gate(&mut told);
                }
            }
            LinkUp::OpenRefused { detail, .. } => {
                let detail = if detail.is_empty() {
                    "no reason given".to_owned()
                } else {
                    detail
                };
                told.notes
                    .push(format!("the agent's toolbox didn't open a shell: {detail}"));
            }
            LinkUp::Unknown => {}
        }
        told
    }

    /// the link ended (MICA and its toolbox gone): every shell it held
    /// closes, and the human's line is answered `eof`
    pub fn link_closed(&mut self) -> Told {
        let mut told = Told::default();
        self.link.shells.clear();
        self.link.drop_gate(&mut told);
        told
    }

    /// a watcher's `shell-*` frame, sent down the link
    pub(super) fn link_input(
        &mut self,
        from: ClientId,
        frame: wire::WatcherInput,
    ) -> Result<Told, String> {
        use wire::WatcherInput as In;
        let mut told = Told::default();
        if let In::Stop { shell, id } = frame {
            if self.link.shell(&shell).is_some() {
                down(&mut told, &LinkDown::Stop { shell, id });
            }
            return Ok(told);
        }
        self.touch(from);
        let link = &mut self.link;
        let no_shell = |name: &str| format!("no shell {name} is open");
        match frame {
            In::Input { shell, data } => {
                if STANDARD.decode(&data).is_err() {
                    return Err("a `shell-input` carries its bytes as base64 in `data`".into());
                }
                link.shell(&shell).ok_or_else(|| no_shell(&shell))?;
                down(&mut told, &LinkDown::Input { shell, data });
            }
            In::Resize { shell, rows, cols } => {
                let open = link.shell(&shell).ok_or_else(|| no_shell(&shell))?;
                let frame = json!({"type": "resize", "rows": rows, "cols": cols});
                let forward = open.screen.input(from, &frame)?;
                told.to_watchers.extend(open.named_all(forward.deliveries));
                if forward.line.is_some() {
                    down(&mut told, &LinkDown::Resize { shell, rows, cols });
                }
            }
            In::TakeControl { shell, rows, cols } => {
                let open = link.shell(&shell).ok_or_else(|| no_shell(&shell))?;
                let mut frame = json!({"type": "take-control"});
                if let Some(rows) = rows {
                    frame["rows"] = rows.into();
                }
                if let Some(cols) = cols {
                    frame["cols"] = cols.into();
                }
                let forward = open.screen.input(from, &frame)?;
                told.to_watchers.extend(open.named_all(forward.deliveries));
                if forward.line.is_some() {
                    let size = open.screen.size();
                    let frame = LinkDown::TakeControl {
                        shell,
                        rows: Some(size.rows),
                        cols: Some(size.cols),
                    };
                    down(&mut told, &frame);
                }
            }
            In::Open { sandboxed } => {
                if !sandboxed && link.shell(wire::UNSANDBOXED).is_some() {
                    return Err("the unsandboxed shell is open already".into());
                }
                let size = link
                    .shells
                    .first()
                    .map_or(terminal::DEFAULT_SIZE, |first| first.screen.size());
                link.reqs += 1;
                let frame = LinkDown::Open {
                    req: format!("m{}", link.reqs),
                    sandboxed,
                    rows: Some(size.rows),
                    cols: Some(size.cols),
                };
                down(&mut told, &frame);
            }
            In::Close { shell } => {
                if shell == wire::FIRST {
                    return Err("shell 1 lives as long as its session".into());
                }
                link.shell(&shell).ok_or_else(|| no_shell(&shell))?;
                down(&mut told, &LinkDown::Close { shell });
            }
            In::Stop { .. } => unreachable!("handled above"),
        }
        Ok(told)
    }

    /// MICA's `shell` gate for a line in shell `name`, sent down as a
    /// `shell-line` the toolbox runs; `eof` when that shell isn't open
    pub(super) fn link_gate(&mut self, name: String, command: String, shared: bool) -> Told {
        let mut told = Told::default();
        let id = self.new_id();
        let link = &mut self.link;
        let Some(cwd) = link.shell(&name).map(|shell| shell.cwd.clone()) else {
            told.notes
                .push(format!("no shell {name} is open: the line didn't run"));
            told.eof();
            return told;
        };
        // MICA waits on one gate at a time: an older one is over
        link.drop_gate(&mut told);
        let origin = if shared {
            Origin::HumanShared
        } else {
            Origin::Human
        };
        let frame = LinkDown::Line {
            shell: name.clone(),
            id: id.clone(),
            command: command.clone(),
            origin,
            stdin: Stdin::Terminal,
            cwd,
        };
        down(&mut told, &frame);
        link.gate = Some(Gate {
            id,
            shell: name,
            command,
            shared,
            output: Vec::new(),
            running: false,
        });
        told
    }

    /// the shell the human's line for MICA's gate runs or waits in
    pub(super) fn link_gate_shell(&self) -> Option<String> {
        self.link.gate.as_ref().map(|gate| gate.shell.clone())
    }

    /// a ^C to the human's line for MICA's gate, down the link
    pub(super) fn link_interrupt_gate(&mut self) -> Option<Told> {
        let gate = self.link.gate.as_ref()?;
        let mut told = Told::default();
        let frame = LinkDown::Stop {
            shell: gate.shell.clone(),
            id: gate.id.clone(),
        };
        down(&mut told, &frame);
        Some(told)
    }
}

/// the `shell` gate's answer: what ran, its output for `$$` alone, its
/// status, and where it ended
fn gate_answer(
    real_root: &std::path::Path,
    root: &std::path::Path,
    gate: Gate,
    status: i64,
    cwd: Option<&str>,
) -> String {
    let output = if gate.shared {
        let text = wire::plain_text(&gate.output);
        wire::capped(&text).0.to_owned()
    } else {
        String::new()
    };
    let (cwd, cwd_outside) = cwd.map_or((None, None), |cwd| place(real_root, root, cwd));
    let reply = GateReply::Shell {
        command: gate.command,
        output,
        code: status,
        cwd,
        cwd_outside,
    };
    serde_json::to_string(&reply).expect("a reply is JSON")
}

#[cfg(test)]
mod tests;
