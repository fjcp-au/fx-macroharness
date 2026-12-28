//! The harness's info lines on its clients and sessions, and an instance's
//! unexpected exit at error, with the last lines of its stderr.
//!
//! - **Clients:** connected (on stdio, from this Mac or from afar), lost
//!   (kept for the watcher grace), gone
//! - **Sessions:** started (kind, location, pid), ended (why, and the exit)
//! - **A crash:** an instance that exits by itself with a code other than
//!   0, or by a signal, is an error line with the last of its stderr; a
//!   terminal's shell is the exception: its exit is the person's, and its
//!   stderr is the PTY's, never piped
//! - **The tail:** each instance's last `TAIL_LINES` lines of stderr, each
//!   cut at `TAIL_LINE_CAP` characters, kept by its key until it exits

use std::collections::{HashMap, VecDeque};

use macroharness_terminal::terminal;
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::EndReason;

/// how many of an instance's last stderr lines a crash's line carries
pub(super) const TAIL_LINES: usize = 10;

/// the characters kept of each of those lines
pub(super) const TAIL_LINE_CAP: usize = 400;

/// each live instance's last stderr lines, by its key
#[derive(Debug, Default)]
pub(super) struct Tails(HashMap<String, VecDeque<String>>);

impl Tails {
    /// one line of `key`'s stderr, the oldest dropped past `TAIL_LINES`
    pub(super) fn push(&mut self, key: &str, text: &str) {
        let tail = self.0.entry(key.to_owned()).or_default();
        let text = text.trim_end();
        let mut line: String = text.chars().take(TAIL_LINE_CAP).collect();
        if line.len() < text.len() {
            line.push('…');
        }
        tail.push_back(line);
        while tail.len() > TAIL_LINES {
            tail.pop_front();
        }
    }

    /// `key`'s tail, forgotten: it has exited
    pub(super) fn take(&mut self, key: &str) -> Vec<String> {
        self.0.remove(key).map(Vec::from).unwrap_or_default()
    }
}

/// a client's connection, as the log says it
pub(super) fn connected_line(client: ClientId, remote: bool, stdio: bool) -> String {
    let how = if stdio {
        "on stdio"
    } else if remote {
        "from another machine"
    } else {
        "from this Mac"
    };
    format!("client {client} connected {how}")
}

/// a session's start, as the log says it
pub(super) fn started_line(session: &str, kind: &str, location: &str, pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!("session {session} started: {kind} at {location}, pid {pid}"),
        None => format!("session {session} started: {kind} at {location}"),
    }
}

/// an instance's end, as the log says it: `key` and why it ended
pub(super) fn ended_line(key: &str, why: &str, code: Option<i32>) -> String {
    format!("session {key} ended ({why}), {}", exit_text(code))
}

/// the error line for an instance that exited by itself, if it crashed:
/// a code other than 0, or a signal, but never a terminal's
pub(super) fn crash_line(
    key: &str,
    kind: &str,
    location: &str,
    code: Option<i32>,
    tail: &[String],
) -> Option<String> {
    if kind == terminal::KIND || code == Some(0) {
        return None;
    }
    let said = if tail.is_empty() {
        "its stderr was empty".to_owned()
    } else {
        format!("the last of its stderr:\n{}", tail.join("\n"))
    };
    Some(format!(
        "session {key} ({kind} at {location}) exited unexpectedly, {}; {said}",
        exit_text(code)
    ))
}

/// why a session ended, as the wire names it (`last-watcher-left`)
pub(super) fn reason_name(reason: EndReason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|name| name.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{reason:?}"))
}

/// an exit, in words
fn exit_text(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("exit {code}"),
        None => "killed by a signal".to_owned(),
    }
}
