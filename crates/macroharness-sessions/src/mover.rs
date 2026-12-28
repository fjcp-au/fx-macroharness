//! Mover sessions: the macromail mover (`fx-macromail run`, its JSONL
//! protocol on stdio) for the whole macrospace, at most one per harness.
//! The harness relays the mover's lines whole, as it does MICA's, and passes
//! the watchers' requests (`restart`, `collect-deliver`) down.
//!
//! - **Last values:** a watcher that attaches late gets the mover's state as
//!   it stands: its `hello`, its latest `microboxes` report, and a `held` line
//!   for each message still held (one `delivered` or `withdrawn` since lets it
//!   go). `delivered`, `withdrawn`, `error` and `bye` are events, and pass by
//! - **No restarts:** a mover that exits ends its session; a client starts
//!   another
//! - **Its log:** the mover writes its own (`fx-macromail run --log-level`),
//!   at the harness's level; its stderr is the same lines, which the
//!   harness passes on to the watchers and keeps the last of for a crash's
//!   line

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use macroharness_process::Launch;
use macroharness_wire::kind::{Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime};

/// the kind's name on the wire
pub const KIND: &str = "mover";

/// the location every mover session has: the macrospace root
pub const LOCATION: &str = ".";

/// a mover session's start options: none yet
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StartOptions {}

/// how to run the mover over the macrospace at `root`, logging at `level`
/// (a level's name): `fx-macromail run -r ROOT --log-level LEVEL`, in the
/// root. Refused anywhere but the root
pub fn launch(
    root: &Path,
    location: &str,
    payload: &Value,
    program: &str,
    level: &str,
) -> Result<Launch, String> {
    if location != LOCATION {
        return Err(format!(
            "a mover session's location is the macrospace root (\".\"), not {location:?}"
        ));
    }
    if !payload.is_null() {
        serde_json::from_value::<StartOptions>(payload.clone())
            .map_err(|err| format!("bad mover start payload: {err}"))?;
    }
    Ok(Launch {
        program: program.into(),
        args: vec![
            "run".into(),
            "-r".into(),
            root.display().to_string(),
            "--log-level".into(),
            level.into(),
        ],
        dir: root.to_path_buf(),
        env: vec![],
        pty: None,
    })
}

/// a mover session's runtime: its last values
#[derive(Debug, Default)]
pub struct Mover {
    hello: Option<Value>,
    microboxes: Option<Value>,
    /// the messages held now, each by its id, in the order first held
    held: Vec<(String, Value)>,
}

impl Mover {
    pub fn new() -> Self {
        Self::default()
    }

    fn release(&mut self, id: Option<&str>) {
        if let Some(id) = id {
            self.held.retain(|(held, _)| held != id);
        }
    }
}

impl Runtime for Mover {
    fn output(&mut self, payload: Value) -> Outcome {
        let id = payload.get("id").and_then(Value::as_str).map(str::to_owned);
        match payload.get("type").and_then(Value::as_str) {
            Some("hello") => self.hello = Some(payload.clone()),
            Some("microboxes") => self.microboxes = Some(payload.clone()),
            Some("held") => {
                if let Some(id) = id {
                    match self.held.iter_mut().find(|(held, _)| *held == id) {
                        Some((_, line)) => *line = payload.clone(),
                        None => self.held.push((id, payload.clone())),
                    }
                }
            }
            Some("delivered" | "withdrawn") => self.release(id.as_deref()),
            _ => {}
        }
        Outcome {
            deliveries: vec![Delivery {
                to: Route::All,
                payload,
            }],
            to_instance: vec![],
        }
    }

    fn input(&mut self, _from: ClientId, payload: &Value) -> Result<Forward, String> {
        if payload.get("type").and_then(Value::as_str).is_none() {
            return Err("a mover request is a JSON object with a `type`".into());
        }
        Ok(Forward {
            line: Some(payload.to_string()),
            resolved: None,
            deliveries: vec![],
        })
    }

    fn attached(&mut self, _watcher: ClientId) -> Catchup {
        let to_watcher = self
            .hello
            .iter()
            .chain(&self.microboxes)
            .chain(self.held.iter().map(|(_, line)| line))
            .cloned()
            .collect();
        Catchup {
            to_watcher,
            to_instance: vec![],
        }
    }

    fn detached(&mut self, _watcher: ClientId) -> Vec<String> {
        vec![]
    }

    /// how many messages are held, as last told
    fn summary(&self) -> Option<Value> {
        Some(serde_json::json!({"held": self.held.len()}))
    }
}

#[cfg(test)]
mod tests;
