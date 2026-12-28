//! What the clock makes due in a session's runtime (`Runtime::due` and
//! `Runtime::deadline`), through the hub: its deadline wakes the hub, and its
//! deliveries go to the watchers they name. A hub not running, with a session
//! of a fake runtime put in by hand, so no test waits out an agent's gate wait.

use macroharness_wire::kind::{Catchup, Outcome as RuntimeOutcome};

use super::*;

/// a runtime with one delivery due at `at`, for watcher `to`, given once
struct Timed {
    at: Option<Instant>,
    to: ClientId,
}

impl Runtime for Timed {
    fn output(&mut self, _payload: Value) -> RuntimeOutcome {
        RuntimeOutcome::default()
    }

    fn input(&mut self, _from: ClientId, _payload: &Value) -> Result<Forward, String> {
        Err("not here".into())
    }

    fn attached(&mut self, _watcher: ClientId) -> Catchup {
        Catchup::default()
    }

    fn detached(&mut self, _watcher: ClientId) -> Vec<String> {
        Vec::new()
    }

    fn due(&mut self, now: Instant) -> Vec<Delivery> {
        match self.at {
            Some(at) if now >= at => {
                self.at = None;
                vec![Delivery {
                    to: Route::Only(self.to),
                    payload: json!({"type":"gate","name":"approval"}),
                }]
            }
            _ => Vec::new(),
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.at
    }
}

struct Idle;

impl Instance for Idle {
    fn send(&mut self, _line: String) {}
    fn close(&mut self) {}
    fn kill(&mut self) {}
}

fn client(hub: &mut Hub, id: ClientId) -> Receiver<Outbound> {
    let (tx, rx) = mpsc::channel();
    hub.clients.0.insert(
        id,
        Client {
            tx,
            lost_since: None,
            remote: false,
            loopback: false,
            focus: None,
            ticks: false,
            stdio: false,
        },
    );
    rx
}

/// the events (`event` lines) a client has been sent so far
fn events(rx: &Receiver<Outbound>) -> Vec<Value> {
    rx.try_iter()
        .filter_map(|out| match out {
            Outbound::Event { payload, .. } => Some(payload),
            _ => None,
        })
        .collect()
}

#[test]
fn a_runtimes_deadline_wakes_the_hub_and_what_is_due_goes_to_its_watcher() {
    let root = tempfile::tempdir().unwrap();
    let mut settings = Settings::new(root.path());
    settings.user_config = root.path().join("no-user-config");
    settings.state_dir = root.path().join("state");
    let (mut hub, _handle) = Hub::new(settings, Box::new(FakeSpawner::default()));
    let (a, b) = (client(&mut hub, 1), client(&mut hub, 2));
    // (ahead of anything else the hub has due)
    let before = hub.next_deadline();
    let far = Instant::now() + Duration::from_secs(3600);
    let at = before.unwrap_or(far).min(far) - Duration::from_millis(1);
    hub.sessions.insert(
        "s9".into(),
        Session {
            kind: "agent".into(),
            location: "ms".into(),
            key: "s9".into(),
            watchers: [1, 2].into_iter().collect(),
            runtime: Box::new(Timed {
                at: Some(at),
                to: 2,
            }),
            instance: Box::new(Idle),
            summary: Told::default(),
            by_mail: false,
            conversation: None,
            cwd: None,
            home: None,
            name: None,
            first_output: None,
            mail_unsent: None,
            mail_queued_at: None,
            mail_stalled_logged: false,
            folder_told: false,
            watcher_line: false,
            typed_at: None,
            last_line: None,
            queue: Queue::default(),
            pausing: None,
            viewing: None,
            editors: Vec::new(),
            shells: None,
            shell_link: None,
            no_link_noted: false,
            down: None,
            held_task: None,
            held_note: None,
            agent_fields: None,
            restarted: false,
            standing: false,
            package_tries: Default::default(),
        },
    );

    assert_eq!(hub.next_deadline(), Some(at));
    hub.runtimes_due(at - Duration::from_secs(1));
    assert_eq!(events(&b), Vec::<Value>::new(), "not yet");

    hub.runtimes_due(at);
    assert_eq!(events(&b), [json!({"type":"gate","name":"approval"})]);
    assert_eq!(events(&a), Vec::<Value>::new(), "to the one watcher alone");
    assert_eq!(hub.next_deadline(), before, "given once");
}

/// a hub with nothing else to do, the Red Alert record at `file` (142614)
fn quiet_hub(root: &std::path::Path, file: Option<std::path::PathBuf>) -> Hub {
    let mut settings = Settings::new(root);
    settings.user_config = root.join("no-user-config");
    settings.state_dir = root.join("state");
    settings.red_alert_file = file;
    // its sampler is due every 100 ms in test builds: no other deadline
    settings.thermal = false;
    // nor its keep-awake look, due every 100 ms in test builds (115019)
    settings.keep_awake = false;
    Hub::new(settings, Box::new(FakeSpawner::default())).0
}

#[test]
fn a_quiet_hub_wakes_within_a_second_to_look_at_the_red_alert_record() {
    let root = tempfile::tempdir().unwrap();
    // the control: with no record set, nothing is due within the second, so
    // the check below can only be met by the record's own deadline
    let mut control = quiet_hub(root.path(), None);
    let mut hub = quiet_hub(root.path(), Some(root.path().join("red-alert.toml")));
    // both hubs are built before `now`: a first-time deadline is set at the
    // hub's creation, and a pass at an earlier `now` would skip it
    let now = Instant::now();
    // a first pass of the timers, as the running hub does: what is due at
    // once (first-time deadlines) is done
    control.reap(now);
    let soon = now + Duration::from_millis(1100);
    assert!(
        control.next_deadline().is_none_or(|at| at > soon),
        "the rig has another deadline inside the second"
    );

    hub.reap(now);
    let at = hub.next_deadline().expect("a deadline for the record");
    assert!(at <= soon, "the record is looked at late: {:?}", at - now);
    assert!(at > now, "and not at once, which would spin the hub");
}
