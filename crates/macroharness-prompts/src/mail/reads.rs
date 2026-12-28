//! Reads of mail by any route (000032): a tool call that names mail posted
//! to its session waits, as a pending read keyed by its `call`, for its
//! result. An ok result counts each id it named as handled; a failed one
//! counts none, and fails the nudge whose turn runs.
//!
//! - **Routes:** `mail-read` (`new`: every id posted to the session and seen
//!   before the call, as `read --new`; `id`: that one), `mail-reply`
//!   (`message`), `mail-keep` (`ids`: a keep is a handling, so kept mail
//!   is not nudged at once), `read-file` on a message, and a command
//!   (`fx-macromail` with `read`, `reply`, `archive` or `keep`:
//!   `Mail::command_names`)
//! - **`read-file`:** the path's tail only, `mail/inbox/<id>.md` or
//!   `mail/archive/<id>.md`, never resolved: `$/…`, relative and absolute
//!   paths end the same way; a listing of the inbox names no id
//! - **`mail-archive` needs none:** an archived message leaves the inbox,
//!   and gone is handled
//! - **The session's own mail only:** the inbox is shared, so an id posted
//!   to another session counts nothing for this one
//! - **A result that never comes** (the session ended): the read is
//!   dropped, and nothing counts

use std::collections::BTreeSet;

use serde_json::Value;

use super::{Key, Mail, SessionId, Why};

/// how a read named its mail, for the nudge's outcome line
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Route {
    /// a mail tool: `mail-read`, `mail-reply`, `mail-keep`
    Tool,
    /// `read-file` on a message's file
    ReadFile,
    /// a command that runs `fx-macromail`
    Command,
}

impl Route {
    pub fn as_str(self) -> &'static str {
        match self {
            Route::Tool => "tool",
            Route::ReadFile => "read-file",
            Route::Command => "command",
        }
    }
}

/// a read waiting for its call's result
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRead {
    /// the ids it names, posted to its session
    pub ids: BTreeSet<String>,
    pub route: Route,
}

/// the most reads one session holds waiting for their results
const MAX_PENDING: usize = 64;

/// an id without its `.md`
fn stem(id: &str) -> &str {
    id.strip_suffix(".md").unwrap_or(id)
}

/// the message id a path names, by its tail: `mail/inbox/<id>.md` or
/// `mail/archive/<id>.md`, whatever comes before
pub fn message_path(path: &str) -> Option<&str> {
    let mut parts = path.rsplit('/');
    let file = parts.next()?;
    let folder = parts.next()?;
    let mail = parts.next()?;
    if mail != "mail" || !matches!(folder, "inbox" | "archive") {
        return None;
    }
    file.strip_suffix(".md").filter(|id| !id.is_empty())
}

/// a tool's name without an MCP server's prefix (`mcp__mica__mail-read`)
fn bare(tool: &str) -> &str {
    tool.rsplit("__").next().unwrap_or(tool)
}

impl Mail {
    /// a tool call began (MICA's `tool-banner`): if it reads mail posted to
    /// the session, its ids wait for the call's result (`call_ended`)
    ///
    /// Returns what an `archive` command took from another session
    /// (`command_names`)
    pub fn call_began(
        &mut self,
        session: &str,
        call: &str,
        tool: &str,
        arguments: &Value,
    ) -> Vec<(String, SessionId)> {
        let text = |field: &str| arguments.get(field).and_then(Value::as_str);
        let (ids, route, taken) = if let Some(command) = text("command") {
            let (ids, taken) = self.command_names(session, command);
            (ids, Route::Command, taken)
        } else {
            let mine = self.posted_to(session);
            let named = |id: &str| -> BTreeSet<String> {
                mine.iter()
                    .filter(|mine| stem(mine) == stem(id))
                    .cloned()
                    .collect()
            };
            let ids = match bare(tool) {
                "mail-read" if arguments.get("new").and_then(Value::as_bool) == Some(true) => mine
                    .iter()
                    .filter(|id| self.first_seen.contains_key(*id))
                    .cloned()
                    .collect(),
                "mail-read" => text("id").map(named).unwrap_or_default(),
                "mail-reply" => text("message").map(named).unwrap_or_default(),
                "mail-keep" => arguments
                    .get("ids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .flat_map(|id| named(id))
                    .collect(),
                "read-file" => text("path")
                    .and_then(message_path)
                    .map(named)
                    .unwrap_or_default(),
                _ => BTreeSet::new(),
            };
            let route = if bare(tool) == "read-file" {
                Route::ReadFile
            } else {
                Route::Tool
            };
            (ids, route, Vec::new())
        };
        if !ids.is_empty() {
            let pending = self.pending.entry(session.into()).or_default();
            if pending.len() < MAX_PENDING || pending.contains_key(call) {
                pending.insert(call.to_owned(), PendingRead { ids, route });
            }
        }
        taken
    }

    /// the call's result came (MICA's `tool-result`): an ok one counts each
    /// id its read named as handled; a failed one counts none, and the
    /// nudge whose turn runs failed. The read, if the call was one
    pub fn call_ended(&mut self, session: &str, call: &str, ok: bool) -> Option<PendingRead> {
        let pending = self.pending.get_mut(session)?;
        let read = pending.remove(call)?;
        if pending.is_empty() {
            self.pending.remove(session);
        }
        if ok {
            self.count_read(session, &read.ids, read.route);
        } else if let Some(nudge) = self.nudges.get_mut(session) {
            nudge.failed_by(Why::ReadFailed);
        }
        Some(read)
    }

    /// the session ended: its reads still waiting for a result count nothing
    pub fn calls_dropped(&mut self, session: &str) {
        self.pending.remove(session);
    }

    /// the ids a read named that are still posted to the session are
    /// handled, by `route`, and kept for its key (`Mail::kept`)
    pub(super) fn count_read(&mut self, session: &str, ids: &BTreeSet<String>, route: Route) {
        let mine: Vec<(Key, Vec<String>)> = self
            .messages
            .iter()
            .filter(|(key, _)| self.posted(key).is_some_and(|posted| posted == session))
            .map(|(key, waiting)| (key.clone(), waiting.intersection(ids).cloned().collect()))
            .collect();
        let nudge = self.nudges.entry(session.into()).or_default();
        for (key, ids) in mine {
            if ids.is_empty() {
                continue;
            }
            for id in &ids {
                nudge.routes.insert(id.clone(), route);
            }
            nudge.handled.extend(ids.iter().cloned());
            self.kept.entry(key).or_default().extend(ids);
        }
    }
}

#[cfg(test)]
mod tests;
