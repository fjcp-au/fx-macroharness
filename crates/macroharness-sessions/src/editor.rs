//! Editor sessions: a text editor on one file, for the human. The
//! open-file-editor process (`fx-microtoolbox --open-file-editor`) holds the
//! text under the `[toolbox]` rules of its microspace's config chain,
//! applies the writer's edits, saves them (autosave) and watches the file;
//! the harness relays its frames to the watchers and theirs to it
//! (fx-microprotocol's docs/editor-protocol.md), keeps no copy of the text,
//! and decides which watcher is the writer.
//!
//! - **Where, and the tags:** as a viewer's (`viewer`): the file's
//!   microspace runs the process, the file's folder is the location, and an
//!   answer goes to the watcher that asked, its own tag restored
//! - **The writer:** one watcher at a time. The starter is it; with none
//!   (an agent's `open-file-editor`, a reopened editor), the first to
//!   attach. Each watcher is sent its role (`editor-role`) as it starts or
//!   attaches, and again when it changes. Only the writer's `editor-edit`,
//!   `editor-save` and `editor-resolve` go up; a reader's are dropped
//! - **Taking over** (`editor-take-over`, the harness's own): the harness
//!   sends the process an `editor-save` of its own and stops passing the
//!   old writer's frames; the save's answer (`editor-saved`, or an
//!   `editor-state`: `save-failed`, `merging` when a merge waits and
//!   nothing is saved, or `missing` when the file is gone from disk and
//!   nothing is written) moves the role, and both are told. The
//!   writer leaving hands over the same way, to the watcher left first in
//!   line; with nobody left, its edits are saved and the next to attach
//!   writes
//! - **Saves:** every save the harness passes up carries a tag of its own
//!   (`save-N`), so its answer goes to every watcher (the asker's own tag
//!   restored for it alone): each needs to know the file holds the text.
//!   The harness's own saves (a take-over, the writer leaving, a stop) carry
//!   `if_present`, so a file gone from disk is not written back; a writer's
//!   save passes as it sent it (Save Again writes it back)
//! - **Closing:** only a front end's `stop`; the process is asked to save
//!   first (`closing`), then its input closes
//! - **The origin:** only the harness marks a frame the file's
//!   conversation's (`origin: conversation`): a front end's claim is
//!   dropped (`Input::from_front_end`), and the conversation's own frames
//!   (from `CONVERSATION`) are marked (`Input::from_conversation`). The
//!   conversation reads, edits and selects; it never saves, resolves or
//!   takes over
//! - **The harness's own frames:** `editor-retarget` (`harness_only`) is
//!   refused from anyone else; the harness sends it when the file moves
//!   (`retarget`), and the process, keeping its text, revision, selection
//!   and undo, answers `editor-retargeted` to every watcher
//! - **State:** the last `editor-state`'s state and the revisions, for the
//!   summary (`unsaved` while edits wait), nothing else

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use microprotocol::editor::{Event, Input, Role};
use serde_json::{json, Value};

use crate::viewer::{tag_down, tag_up, toolbox_launch};
use macroharness_process::Launch;
use macroharness_wire::kind::{
    Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime, CONVERSATION,
};

/// the kind's name on the wire
pub const KIND: &str = microprotocol::editor::KIND;

/// how to run the open-file-editor process for `path` (relative to
/// `microspace`, its root, where it runs)
pub fn launch(microspace: &Path, path: &str, toolbox: &str, level: &str) -> Launch {
    toolbox_launch("--open-file-editor", microspace, path, toolbox, level)
}

/// who a save the harness passed up is for
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asker {
    /// the writer's `editor-save`, with its own tag if it gave one
    Writer(ClientId, Option<String>),
    /// the harness's own, before the writer's role moves (`taking`)
    HandOver,
}

/// an editor session's runtime: the file, its watchers and their roles,
/// and the saves on their way
#[derive(Debug)]
pub struct Editor {
    /// the file, relative to its microspace's root
    path: String,
    /// its microspace's location
    microspace: String,
    /// the last `editor-state`'s state (`None`: the process hasn't said)
    state: Option<String>,
    /// the text's revision, and the one the file holds
    rev: u64,
    saved_rev: u64,
    watchers: BTreeSet<ClientId>,
    /// the watcher whose edits go up (`None`: nobody, until one attaches)
    writer: Option<ClientId>,
    /// the watcher the role moves to once the save on its way is answered
    taking: Option<ClientId>,
    /// the saves passed up, by the harness's tag on each
    saves: BTreeMap<String, Asker>,
    next_save: u64,
}

impl Editor {
    pub fn new(path: impl Into<String>, microspace: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            microspace: microspace.into(),
            state: None,
            rev: 0,
            saved_rev: 0,
            watchers: BTreeSet::new(),
            writer: None,
            taking: None,
            saves: BTreeMap::new(),
            next_save: 1,
        }
    }

    /// whether `watcher`'s writer-only frames go up now: it writes, and no
    /// hand-over is under way
    fn writes(&self, watcher: ClientId) -> bool {
        self.writer == Some(watcher) && self.taking.is_none()
    }

    /// a save of the harness's own (for a hand-over) or the writer's, its
    /// tag noted so the answer finds its way
    fn save_line(&mut self, asker: Asker, mut frame: Value) -> String {
        let tag = format!("save-{}", self.next_save);
        self.next_save += 1;
        frame["tag"] = tag.clone().into();
        self.saves.insert(tag, asker);
        frame.to_string()
    }

    /// the writer's role moves to `to` once the old writer's edits are
    /// saved: a save goes up, unless one for a hand-over is on its way
    fn hand_over_to(&mut self, to: ClientId) -> Option<String> {
        let saving = self.taking.is_some();
        self.taking = Some(to);
        (!saving).then(|| self.save_line(Asker::HandOver, own_save()))
    }

    /// the hand-over's save is answered: the role moves, and both are told
    /// (nothing, when the one taking over has left since)
    fn handed_over(&mut self) -> Vec<Delivery> {
        let Some(to) = self.taking.take() else {
            return vec![];
        };
        let mut told = vec![];
        if let Some(old) = self.writer.replace(to) {
            if old != to && self.watchers.contains(&old) {
                told.push(role(old, Role::Reader));
            }
        }
        told.push(role(to, Role::Writer));
        told
    }

    /// a save's answer, for every watcher: the asker's own tag for it alone
    fn saved(&mut self, mut payload: Value, asker: Asker) -> Vec<Delivery> {
        if let Value::Object(fields) = &mut payload {
            fields.remove("tag");
        }
        match asker {
            Asker::Writer(watcher, Some(own)) => {
                let mut theirs = payload.clone();
                theirs["tag"] = own.into();
                vec![
                    Delivery {
                        to: Route::Only(watcher),
                        payload: theirs,
                    },
                    Delivery {
                        to: Route::AllBut(vec![watcher]),
                        payload,
                    },
                ]
            }
            Asker::Writer(_, None) => vec![Delivery {
                to: Route::All,
                payload,
            }],
            Asker::HandOver => {
                let mut told = vec![Delivery {
                    to: Route::All,
                    payload,
                }];
                told.extend(self.handed_over());
                told
            }
        }
    }

    /// the revisions and the state, as the process tells them
    fn track(&mut self, payload: &Value) {
        let number = |field: &str| payload.get(field).and_then(Value::as_u64);
        match payload.get("type").and_then(Value::as_str) {
            Some("editor-state") => {
                if let Some(state) = payload.get("state").and_then(Value::as_str) {
                    self.state = Some(state.into());
                }
                self.rev = number("rev").unwrap_or(self.rev);
                self.saved_rev = number("saved_rev").unwrap_or(self.saved_rev);
            }
            Some("editor-changes" | "editor-content") => {
                self.rev = number("rev").unwrap_or(self.rev);
            }
            Some("editor-saved") => {
                self.saved_rev = number("rev").unwrap_or(self.saved_rev);
                self.rev = self.rev.max(self.saved_rev);
            }
            _ => {}
        }
    }
}

/// a save of the harness's own (a hand-over, the writer leaving, a stop):
/// `if_present`, so a file gone from disk (moved to the Bin) isn't written
/// back; the process answers `editor-state` `missing`, which is no failure.
/// A front end's save is passed as it sent it (Save Again writes it back)
fn own_save() -> Value {
    serde_json::to_value(Input::Save {
        tag: String::new(),
        if_present: true,
    })
    .expect("an editor frame is JSON")
}

/// `editor-role` for one watcher
fn role(watcher: ClientId, role: Role) -> Delivery {
    Delivery {
        to: Route::Only(watcher),
        payload: serde_json::to_value(Event::Role { role }).expect("a role is JSON"),
    }
}

/// an input that becomes `line` for the process, or (`None`) nothing
fn forward(line: Option<String>, deliveries: Vec<Delivery>) -> Forward {
    Forward {
        line,
        resolved: None,
        deliveries,
    }
}

impl Runtime for Editor {
    fn output(&mut self, mut payload: Value) -> Outcome {
        self.track(&payload);
        let tag = payload
            .get("tag")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let answer = matches!(
            payload.get("type").and_then(Value::as_str),
            Some("editor-saved" | "editor-state")
        );
        if let Some(asker) = tag
            .as_ref()
            .filter(|_| answer)
            .and_then(|tag| self.saves.remove(tag))
        {
            return Outcome {
                deliveries: self.saved(payload, asker),
                to_instance: vec![],
            };
        }
        // as a viewer's: an answer for the watcher that asked, or everyone's
        let to = match tag.as_deref().and_then(tag_down) {
            Some((watcher, own)) => {
                let own = own.map(str::to_owned);
                if let Value::Object(fields) = &mut payload {
                    match own {
                        Some(own) => fields.insert("tag".into(), own.into()),
                        None => fields.remove("tag"),
                    };
                }
                Route::Only(watcher)
            }
            None => Route::All,
        };
        Outcome {
            deliveries: vec![Delivery { to, payload }],
            to_instance: vec![],
        }
    }

    fn input(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String> {
        let frame: Input = serde_json::from_value(payload.clone()).map_err(|err| {
            format!(
                "an editor's input is editor-edit, editor-selection, editor-save, editor-resolve, \
                 editor-refresh or editor-take-over, and only `stop` closes it ({err})"
            )
        })?;
        if frame.harness_only() {
            return Err("editor-retarget is the harness's own: it follows the file's moves".into());
        }
        let frame = if from == CONVERSATION {
            if matches!(
                frame,
                Input::Save { .. } | Input::Resolve { .. } | Input::TakeOver { .. }
            ) {
                return Err("the file's conversation reads, edits and selects: \
                     editor-refresh, editor-edit or editor-selection"
                    .into());
            }
            frame.from_conversation()
        } else {
            // only the harness marks a frame the conversation's
            frame.from_front_end()
        };
        let payload = &serde_json::to_value(&frame).expect("an editor frame is JSON");
        let own = payload
            .get("tag")
            .and_then(Value::as_str)
            .filter(|own| !own.is_empty())
            .map(str::to_owned);
        if frame.writer_only() && !self.writes(from) {
            // a reader's, or the old writer's while a hand-over saves: dropped
            return Ok(forward(None, vec![]));
        }
        Ok(match frame {
            Input::TakeOver { .. } if self.writer == Some(from) => {
                // the writer keeps it: any hand-over under way is called off
                self.taking = None;
                forward(None, vec![role(from, Role::Writer)])
            }
            Input::TakeOver { .. } => match self.writer {
                Some(writer) if self.watchers.contains(&writer) => {
                    forward(self.hand_over_to(from), vec![])
                }
                // nobody writes: it does, at once
                _ => {
                    self.writer = Some(from);
                    self.taking = None;
                    forward(None, vec![role(from, Role::Writer)])
                }
            },
            Input::Save { .. } => {
                let line = self.save_line(Asker::Writer(from, own), payload.clone());
                forward(Some(line), vec![])
            }
            _ => {
                let mut line = payload.clone();
                line["tag"] = tag_up(from, own.as_deref()).into();
                forward(Some(line.to_string()), vec![])
            }
        })
    }

    /// the starter writes
    fn started(&mut self, starter: ClientId) -> Vec<Delivery> {
        self.watchers.insert(starter);
        self.writer = Some(starter);
        vec![role(starter, Role::Writer)]
    }

    /// its role (the writer's, when nobody writes); the text it asks for
    /// itself (`editor-refresh`): the harness keeps no copy
    fn attached(&mut self, watcher: ClientId) -> Catchup {
        self.watchers.insert(watcher);
        if self.writer.is_none() && self.taking.is_none() {
            self.writer = Some(watcher);
        }
        let mine = if self.writer == Some(watcher) {
            Role::Writer
        } else {
            Role::Reader
        };
        Catchup {
            to_watcher: vec![role(watcher, mine).payload],
            to_instance: vec![],
        }
    }

    /// the writer leaving: its edits are saved, and the role moves to the
    /// watcher first in line (with none left, the next to attach)
    fn detached(&mut self, watcher: ClientId) -> Vec<String> {
        self.watchers.remove(&watcher);
        if self.taking == Some(watcher) {
            self.taking = None;
        }
        if self.writer != Some(watcher) {
            return vec![];
        }
        self.writer = None;
        if self.taking.is_some() {
            // a hand-over under way goes on: its save is on its way
            return vec![];
        }
        match self.watchers.first().copied() {
            Some(next) => self.hand_over_to(next).into_iter().collect(),
            None => vec![own_save().to_string()],
        }
    }

    /// what waits is saved before the input closes
    fn closing(&mut self) -> Vec<String> {
        vec![own_save().to_string()]
    }

    /// a new process on the new path: its text starts again, the roles stay
    fn moved(&mut self, path: &str) {
        self.path = path.into();
        self.state = None;
        self.rev = 0;
        self.saved_rev = 0;
        self.saves.clear();
        if self.taking.take().is_some() && self.writer.is_none() {
            self.writer = self.watchers.first().copied();
        }
    }

    /// the same process follows the file: it keeps its text, and says so
    /// (`editor-retargeted`)
    fn retarget(&mut self, path: &str) -> Option<String> {
        self.path = path.into();
        let frame = Input::Retarget {
            path: path.into(),
            tag: String::new(),
        };
        Some(serde_json::to_string(&frame).expect("an editor frame is JSON"))
    }

    /// the file (relative to its microspace's root), its microspace's
    /// location, the state once the process has said it, and `unsaved`
    /// while edits wait to be saved
    fn summary(&self) -> Option<Value> {
        let mut summary = json!({"path": self.path, "microspace": self.microspace});
        if let Some(state) = &self.state {
            summary["state"] = state.as_str().into();
        }
        if self.rev > self.saved_rev {
            summary["unsaved"] = true.into();
        }
        Some(summary)
    }
}

#[cfg(test)]
mod tests;
