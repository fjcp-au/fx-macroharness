//! The resume session: the queue of agents brought back after a relaunch,
//! for a front end that shows a strip of it. The harness serves the kind
//! itself, with no process and no thread of its own: the hub owns the queue
//! (`macroharness-core`'s `hub::resuming`), tells the session's watchers each
//! whole snapshot, and handles its three requests; this module is the
//! session's shell. Spec: fx-microprotocol's `docs/resume-queue.md`.
//!
//! - **Whole snapshots:** a watcher gets the latest one when it starts or
//!   joins (it alone), and every watcher a new one whenever the queue changes
//! - **Input:** `resume-pause`, `resume-go` and `resume-skip` only; anything
//!   else is refused here, in the harness's own protocol
//! - **One per harness,** its location the macrospace root; it ends with
//!   its last watcher

use std::sync::{Arc, Mutex};

use microprotocol::resume::Input;
use microprotocol_util::workdir;
use serde::Deserialize;
use serde_json::Value;

use macroharness_process::{Events, Instance};
use macroharness_wire::kind::{Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime};

/// the kind's name on the wire
pub const KIND: &str = microprotocol::resume::KIND;

/// the location every resume session has: the macrospace root
pub const LOCATION: &str = microprotocol::resume::LOCATION;

/// a resume session's start options: none
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StartOptions {}

/// a start is refused at any location but the root (`.`, or a form of it
/// such as `./`), and with any payload field
pub fn check(location: &str, payload: &Value) -> Result<(), String> {
    if workdir::normalise(location).as_deref() != Some(LOCATION) {
        return Err(format!(
            "a resume session's location is the macrospace root (\".\"), not {location:?}"
        ));
    }
    if !payload.is_null() {
        serde_json::from_value::<StartOptions>(payload.clone())
            .map_err(|err| format!("bad resume start payload: {err}"))?;
    }
    Ok(())
}

/// the latest snapshot, shared between the hub (which sets it) and the
/// session's runtime (which gives it to a watcher that joins)
#[derive(Debug, Clone, Default)]
pub struct Snapshot(Arc<Mutex<Option<Value>>>);

impl Snapshot {
    pub fn set(&self, snapshot: Value) {
        *self.0.lock().expect("snapshot lock") = Some(snapshot);
    }

    pub fn get(&self) -> Option<Value> {
        self.0.lock().expect("snapshot lock").clone()
    }
}

/// the resume session's instance: nothing runs; a close or a kill is its
/// exit, at once
pub struct Resume {
    events: Events,
    ended: bool,
}

impl Resume {
    pub fn start(events: Events) -> Self {
        Self {
            events,
            ended: false,
        }
    }

    fn end(&mut self) {
        if !self.ended {
            self.ended = true;
            self.events.exited(Some(0));
        }
    }
}

impl Instance for Resume {
    fn send(&mut self, _line: String) {}

    fn close(&mut self) {
        self.end();
    }

    fn kill(&mut self) {
        self.end();
    }
}

/// a resume session's runtime: the held snapshot to whoever joins, and the
/// three requests the only input (the hub acts on them before they get here;
/// this refuses what isn't one)
#[derive(Debug)]
pub struct ResumeRuntime {
    snapshot: Snapshot,
}

impl ResumeRuntime {
    pub fn new(snapshot: Snapshot) -> Self {
        Self { snapshot }
    }

    fn held(&self) -> Vec<Value> {
        self.snapshot.get().into_iter().collect()
    }
}

impl Runtime for ResumeRuntime {
    fn output(&mut self, payload: Value) -> Outcome {
        Outcome {
            deliveries: vec![Delivery {
                to: Route::All,
                payload,
            }],
            to_instance: vec![],
        }
    }

    fn input(&mut self, _from: ClientId, payload: &Value) -> Result<Forward, String> {
        serde_json::from_value::<Input>(payload.clone()).map_err(|err| {
            format!("a resume session takes only resume-pause, resume-go and resume-skip: {err}")
        })?;
        Ok(Forward {
            line: None,
            resolved: None,
            deliveries: vec![],
        })
    }

    fn attached(&mut self, _watcher: ClientId) -> Catchup {
        Catchup {
            to_watcher: self.held(),
            to_instance: vec![],
        }
    }

    fn detached(&mut self, _watcher: ClientId) -> Vec<String> {
        vec![]
    }

    fn started(&mut self, starter: ClientId) -> Vec<Delivery> {
        self.held()
            .into_iter()
            .map(|payload| Delivery {
                to: Route::Only(starter),
                payload,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_root_and_no_options_start_one() {
        assert!(check(".", &Value::Null).is_ok());
        assert!(check("./", &json!({})).is_ok());
        assert!(check("ms", &Value::Null).is_err());
        assert!(check(".", &json!({"x": 1})).is_err());
    }

    #[test]
    fn a_watcher_that_joins_gets_the_held_snapshot() {
        let snapshot = Snapshot::default();
        let mut runtime = ResumeRuntime::new(snapshot.clone());
        assert!(runtime.attached(1).to_watcher.is_empty());
        snapshot.set(json!({"type": "resume-queue", "entries": []}));
        assert_eq!(runtime.attached(1).to_watcher.len(), 1);
        assert_eq!(runtime.started(2).len(), 1);
    }

    #[test]
    fn a_snapshot_goes_to_everyone_and_a_detach_says_nothing() {
        let mut runtime = ResumeRuntime::new(Snapshot::default());
        let out = runtime.output(json!({"type": "resume-queue"}));
        assert_eq!(out.deliveries.len(), 1);
        assert!(matches!(out.deliveries[0].to, Route::All));
        assert!(out.to_instance.is_empty());
        assert!(runtime.detached(1).is_empty());
    }

    #[test]
    fn a_close_or_a_kill_is_its_exit_once() {
        for kill in [false, true] {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut session = Resume::start(Events::channel("r1", tx));
            session.send("ignored".into());
            assert!(rx.try_recv().is_err());
            if kill {
                session.kill();
            } else {
                session.close();
            }
            session.close();
            assert!(matches!(
                rx.try_recv(),
                Ok(macroharness_process::Event::Exited(Some(0)))
            ));
            assert!(rx.try_recv().is_err(), "the exit comes once");
        }
    }

    #[test]
    fn it_takes_only_its_three_requests() {
        let mut runtime = ResumeRuntime::new(Snapshot::default());
        for line in [
            json!({"type": "resume-pause"}),
            json!({"type": "resume-go"}),
            json!({"type": "resume-skip", "all": true}),
        ] {
            assert!(runtime.input(1, &line).is_ok(), "{line}");
        }
        assert!(runtime.input(1, &json!({"type": "mark-read"})).is_err());
        assert!(runtime
            .input(1, &json!({"type": "resume-skip", "microspace": "a"}))
            .is_err());
    }
}
