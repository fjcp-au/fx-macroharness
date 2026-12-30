//! The hub with a fake MICA: in-process instances the test speaks for, and
//! in-process clients as watchers.

use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

use serde_json::json;

use super::*;
use macroharness_process::{Launch, ShellLink};
use macroharness_prompts::mail::Change;

const WAIT: Duration = Duration::from_secs(5);
/// every fake instance's process id
const FAKE_PID: u32 = 4242;
/// the rigs' agent cap: small, so a test fills a microspace with few agents
const CAP: usize = 12;
/// the rigs' tree throttle: shorter than a harness's, so the nav tests wait
/// less
const NAV_THROTTLE: Duration = Duration::from_millis(250);

/// one fake instance, as the test sees it
#[derive(Clone)]
struct Fake {
    /// its launch, but the `--restart-from` handoff an agent's MICA gets
    /// first (`handoff`)
    launch: Launch,
    /// the value of an agent's `--restart-from`, the handoff miha's
    /// `restart.rs` reads
    handoff: Option<Value>,
    events: Events,
    received: Arc<Mutex<Vec<String>>>,
    closed: Arc<AtomicBool>,
    killed: Arc<AtomicBool>,
    /// its kill doesn't take (as when the sandbox refuses the signal)
    stubborn: Arc<AtomicBool>,
    /// MICA's end of its shell link, when it was spawned with one
    /// (`spawn_linked`): a real socket, the hub holding the other end
    link: Option<Arc<std::os::unix::net::UnixStream>>,
}

impl Fake {
    /// MICA writes one line
    fn says(&self, line: Value) {
        self.events.line(line.to_string());
    }

    /// what it was sent, but the `harness` line every MICA gets first
    fn received(&self) -> Vec<String> {
        let mut lines = self.received_all();
        lines.retain(|line| !line.starts_with(r#"{"type":"harness""#));
        lines
    }

    fn received_all(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }

    /// the `harness` line its handoff carries
    fn handed_harness(&self) -> Value {
        let handoff = self.handoff.as_ref().expect("launched with a handoff");
        let carried: Value =
            serde_json::from_str(handoff["harness"].as_str().expect("a string")).unwrap();
        carried["harness"].clone()
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }
}

/// a fake and the process id it reports
struct FakeInstance(Fake, u32);

impl Instance for FakeInstance {
    fn send(&mut self, line: String) {
        self.0.received.lock().unwrap().push(line);
    }

    fn close(&mut self) {
        self.0.closed.store(true, Ordering::SeqCst);
    }

    fn kill(&mut self) {
        // as a process does: SIGKILL, and its exit follows
        self.0.killed.store(true, Ordering::SeqCst);
        if !self.0.stubborn.load(Ordering::SeqCst) {
            self.0.events.exited(None);
        }
    }

    fn pid(&self) -> Option<u32> {
        Some(self.1)
    }
}

#[derive(Clone, Default)]
struct FakeSpawner {
    spawned: Arc<Mutex<Vec<Fake>>>,
    fail: Arc<AtomicBool>,
    /// the process id the instances spawned from now report, `FAKE_PID`
    /// when none (the test's own, say, to match a lock it holds)
    pid: Arc<Mutex<Option<u32>>>,
    /// the program run for real, not faked (an outside test's toolbox)
    real: Arc<Mutex<Option<String>>>,
}

impl Spawner for FakeSpawner {
    fn spawn_linked(
        &mut self,
        launch: Launch,
        events: Events,
    ) -> Result<(Box<dyn Instance>, Option<ShellLink>), String> {
        if self.real.lock().unwrap().as_deref() == Some(launch.program.as_str()) {
            return macroharness_process::ProcessSpawner.spawn_linked(launch, events);
        }
        let instance = self.spawn(launch, events)?;
        let (link, theirs) = ShellLink::pair().unwrap();
        let mut spawned = self.spawned.lock().unwrap();
        let fake = spawned.last_mut().expect("just spawned");
        fake.link = Some(Arc::new(std::os::unix::net::UnixStream::from(theirs)));
        Ok((instance, Some(link)))
    }

    fn spawn(&mut self, launch: Launch, events: Events) -> Result<Box<dyn Instance>, String> {
        if self.real.lock().unwrap().as_deref() == Some(launch.program.as_str()) {
            return macroharness_process::ProcessSpawner.spawn(launch, events);
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(format!("can't run {}: no such file", launch.program));
        }
        let mut launch = launch;
        let handoff = launch
            .args
            .first()
            .and_then(|arg| arg.strip_prefix("--restart-from="))
            .map(|value| serde_json::from_str(value).expect("the handoff is JSON"));
        if handoff.is_some() {
            launch.args.remove(0);
        }
        let fake = Fake {
            launch,
            handoff,
            events,
            received: Arc::default(),
            closed: Arc::default(),
            killed: Arc::default(),
            stubborn: Arc::default(),
            link: None,
        };
        self.spawned.lock().unwrap().push(fake.clone());
        let pid = self.pid.lock().unwrap().unwrap_or(FAKE_PID);
        Ok(Box::new(FakeInstance(fake, pid)))
    }
}

/// a listener that only notes what the hub asks of it
#[derive(Clone, Default)]
struct FakeNetwork {
    calls: Arc<Mutex<Vec<String>>>,
    port: Arc<Mutex<Option<u16>>>,
}

impl Network for FakeNetwork {
    fn share(&mut self, port: Option<u16>, token: &str) -> Result<u16, String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("share {port:?} {token}"));
        let mut on = self.port.lock().unwrap();
        match (*on, port) {
            (Some(on), Some(port)) if on != port => {
                Err(format!("already sharing on port {on}: unshare first"))
            }
            (Some(on), _) => Ok(on),
            (None, port) => Ok(*on.insert(port.unwrap_or(49152))),
        }
    }

    fn unshare(&mut self) {
        self.calls.lock().unwrap().push("unshare".into());
        *self.port.lock().unwrap() = None;
    }
}

impl FakeNetwork {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

/// each microspace's mail archive asked for: its folder and the ids
type MailArchives = Vec<(PathBuf, Vec<String>)>;

/// `fx-macromail recipient` and `archive`, as the tests see them: each
/// change and each archive noted, and done at once (a change refused when
/// `fail` is set; a message's archive when its id is in `refuse_mail`; an
/// archive's answer held back while `hold_mail` is set, until
/// `release_mail`)
#[derive(Clone, Default)]
struct FakeRecipients {
    changes: Arc<Mutex<Vec<(PathBuf, Change, String)>>>,
    fail: Arc<Mutex<Option<String>>>,
    archived: Arc<Mutex<MailArchives>>,
    refuse_mail: Arc<Mutex<BTreeSet<String>>>,
    hold_mail: Arc<Mutex<bool>>,
    held_mail: Arc<Mutex<Option<HeldMail>>>,
}

/// an archive's answer held back
type HeldMail = Box<dyn FnOnce() + Send>;

impl Recipients for FakeRecipients {
    fn change(
        &mut self,
        microspace: &std::path::Path,
        change: Change,
        conversation: &str,
        done: macroharness_prompts::mail::RecipientDone,
    ) {
        self.changes
            .lock()
            .unwrap()
            .push((microspace.to_owned(), change, conversation.into()));
        done(match self.fail.lock().unwrap().clone() {
            Some(message) => Err(message),
            None => Ok(()),
        });
    }

    fn archive_mail(
        &mut self,
        microspace: &std::path::Path,
        ids: Vec<String>,
        done: macroharness_prompts::mail::MailArchivedDone,
    ) {
        self.archived
            .lock()
            .unwrap()
            .push((microspace.to_owned(), ids.clone()));
        let refused = self.refuse_mail.lock().unwrap().clone();
        let moved = ids
            .into_iter()
            .map(|id| {
                let result = if refused.contains(&id) {
                    Err(format!("can't archive {id}"))
                } else {
                    Ok(())
                };
                (id, result)
            })
            .collect();
        if *self.hold_mail.lock().unwrap() {
            *self.held_mail.lock().unwrap() = Some(Box::new(move || done(moved)));
        } else {
            done(moved);
        }
    }
}

impl FakeRecipients {
    /// whether an archive's answer is held back
    fn holds_mail(&self) -> bool {
        self.held_mail.lock().unwrap().is_some()
    }

    /// give the held answer, and hold no more
    fn release_mail(&self) {
        *self.hold_mail.lock().unwrap() = false;
        let held = self.held_mail.lock().unwrap().take();
        if let Some(held) = held {
            held();
        }
    }

    /// each archive of kept mail, as `(microbox, ids)`
    fn archived_mail(&self) -> Vec<(PathBuf, Vec<String>)> {
        self.archived.lock().unwrap().clone()
    }

    /// the follows only
    fn set(&self) -> Vec<(PathBuf, String)> {
        self.changes()
            .into_iter()
            .filter(|(_, change, _)| *change == Change::Follow)
            .map(|(dir, _, conversation)| (dir, conversation))
            .collect()
    }

    fn changes(&self) -> Vec<(PathBuf, Change, String)> {
        self.changes.lock().unwrap().clone()
    }

    fn fail_with(&self, message: &str) {
        *self.fail.lock().unwrap() = Some(message.into());
    }
}

/// a running hub over a macrospace with one microspace, `ms`
struct Rig {
    handle: HubHandle,
    spawner: FakeSpawner,
    network: FakeNetwork,
    recipients: FakeRecipients,
    pusher: pushes::FakePusher,
    maker: make::FakeMaker,
    trasher: scratch::FakeTrasher,
    deleter: delete::FakeDeleter,
    renamer: rename::FakeRenamer,
    copier: moving::FakeCopier,
    archiver: archive::FakeArchiver,
    /// switches inactive agents to the emergency provider and back
    switcher: emergency::FakeSwitcher,
    /// answers what an agent starts with: nothing, until a test says
    starts: starts::FakeStarts,
    /// every toolbox's `--features`: none, until a test says
    probe: fencing::FakeProbe,
    /// the toolbox's `reminders`: every call recorded
    reminders: super::schedules::FakeReminders,
    /// the call reminders' `reminder-run`: every run recorded, held until the test ends it
    runs: super::reminder_runs::FakeRuns,
    /// the toolbox's `shells` (the migration's `import`): every call recorded
    shells: super::shells_import::FakeShells,
    /// what the hub logged (the sweeps' and the automatic archive's lines)
    log: Arc<Mutex<Vec<String>>>,
    /// what the hub logged of the asks and the clients' focus
    ask_log: Arc<Mutex<Vec<String>>>,
    hub: Option<JoinHandle<()>>,
    root: tempfile::TempDir,
    /// holds the scratch macrospace (`scratch/`, made on first use)
    scratch: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        Self::with(|_| {})
    }

    fn with(tweak: impl FnOnce(&mut Settings)) -> Self {
        Self::over(tempfile::tempdir().unwrap(), tweak)
    }

    /// over a root of the test's own (one an earlier rig left, say)
    fn over(root: tempfile::TempDir, tweak: impl FnOnce(&mut Settings)) -> Self {
        Self::gauged(root, tweak, None)
    }

    /// as `over`, with a gauge of the test's own for the resume queue's pacing
    fn gauged(
        root: tempfile::TempDir,
        tweak: impl FnOnce(&mut Settings),
        gauge: Option<Box<dyn Gauge>>,
    ) -> Self {
        Self::made(root, tweak, gauge, None)
    }

    /// as `gauged`, the pacer on a clock of the test's own
    fn made(
        root: tempfile::TempDir,
        tweak: impl FnOnce(&mut Settings),
        gauge: Option<Box<dyn Gauge>>,
        clock: Option<super::pacing::Clock>,
    ) -> Self {
        Self::built(root, tweak, gauge, clock, Default::default())
    }

    /// as `made`, with this toolbox `reminders` (one set to fail before the hub starts, say)
    fn built(
        root: tempfile::TempDir,
        tweak: impl FnOnce(&mut Settings),
        gauge: Option<Box<dyn Gauge>>,
        clock: Option<super::pacing::Clock>,
        reminders: super::schedules::FakeReminders,
    ) -> Self {
        Self::assembled(root, tweak, gauge, clock, reminders, Default::default())
    }

    /// as `built`, with this toolbox `shells` (one set to fail before the hub starts, say)
    fn assembled(
        root: tempfile::TempDir,
        tweak: impl FnOnce(&mut Settings),
        gauge: Option<Box<dyn Gauge>>,
        clock: Option<super::pacing::Clock>,
        reminders: super::schedules::FakeReminders,
        shells: super::shells_import::FakeShells,
    ) -> Self {
        std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
        std::fs::create_dir_all(root.path().join("ms/docs")).unwrap();
        std::fs::write(root.path().join("file"), "").unwrap();
        let mut settings = Settings::new(root.path());
        // never the user's own config
        settings.user_config = root.path().join("no-user-config");
        // never the user's own state (the resume report's row, say); in
        // the microspace's config folder, where no listing looks
        settings.state_dir = root.path().join("ms/.microspace/test-state");
        settings.mica = "fake-mica".into();
        settings.macromail = "fake-macromail".into();
        settings.shell = "fake-shell".into();
        settings.toolbox = "fake-toolbox".into();
        // mail prompting starts sessions of its own: on only where tested
        settings.mail_prompts = false;
        // listing again on a timer: on only where tested
        settings.relist = Duration::ZERO;
        // following the indexed files on a timer: on only where tested
        settings.follow = Duration::ZERO;
        // the tree, and the listing pushed before it, on each change: on
        // only where tested (a pushed listing would come between a test's
        // lines)
        settings.nav_follow = false;
        settings.nav_throttle = NAV_THROTTLE;
        settings.shells = false;
        // the Mac's heat (the heat log, the queue's hold): on only where
        // tested, with a gauge of the test's own
        settings.thermal = false;
        // the Mac's sleep assertion (and `pmset`): on only where tested,
        // with a gauge of the test's own
        settings.keep_awake = false;
        settings.agent_cap = CAP;
        let scratch = tempfile::tempdir().unwrap();
        settings.scratch = scratch.path().join("scratch");
        tweak(&mut settings);
        let spawner = FakeSpawner::default();
        // a toolbox the test names (an outside test's) runs for real
        if settings.toolbox != "fake-toolbox" {
            *spawner.real.lock().unwrap() = Some(settings.toolbox.clone());
        }
        let network = FakeNetwork::default();
        let recipients = FakeRecipients::default();
        let pusher = pushes::FakePusher::default();
        let maker = make::FakeMaker::default();
        let trasher = scratch::FakeTrasher::default();
        let deleter = delete::FakeDeleter::default();
        let renamer = rename::FakeRenamer::default();
        let copier = moving::FakeCopier::default();
        let archiver = archive::FakeArchiver::default();
        let switcher = emergency::FakeSwitcher::default();
        let starts = starts::FakeStarts::default();
        let probe = fencing::FakeProbe::default();
        let runs = super::reminder_runs::FakeRuns::default();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let ask_log = Arc::new(Mutex::new(Vec::new()));
        let asks_seen = ask_log.clone();
        let (hub, handle) = Hub::new(settings, Box::new(spawner.clone()));
        let hub = hub
            .with_network(Box::new(network.clone()))
            .with_recipients(Box::new(recipients.clone()))
            .with_pusher(Box::new(pusher.clone()))
            .with_maker(Box::new(maker.clone()))
            .with_trasher(Box::new(trasher.clone()))
            .with_deleter(Box::new(deleter.clone()))
            .with_renamer(Box::new(renamer.clone()))
            .with_copier(Box::new(copier.clone()))
            .with_archiver(Box::new(archiver.clone()))
            .with_switcher(Box::new(switcher.clone()))
            .with_starts(Box::new(starts.clone()))
            .with_fencing_probe(Box::new(probe.clone()))
            .with_reminder_command(Box::new(reminders.clone()))
            .with_reminder_runner(Box::new(runs.clone()))
            .with_shells_command(Box::new(shells.clone()))
            .with_prompt_hashes(Box::new(cold::FakeHashes::default()))
            .with_sweep_log(Arc::new(move |line| {
                seen.lock().unwrap().push(line.to_owned());
            }))
            .with_ask_log(Arc::new(move |line| {
                asks_seen.lock().unwrap().push(line.to_owned());
            }));
        // never the real assertion or `pmset`, even when a config re-read turns
        // keep-awake on (`cap_tick`): the system gauge but for those two
        let hub = match gauge {
            Some(gauge) => hub.with_gauge(gauge),
            None => hub.with_gauge(Box::new(NoAssertion)),
        };
        let hub = match clock {
            Some(clock) => hub.with_pacing_clock(clock),
            None => hub,
        };
        let hub = Some(thread::spawn(move || hub.run()));
        Self {
            handle,
            spawner,
            network,
            recipients,
            pusher,
            maker,
            trasher,
            deleter,
            renamer,
            copier,
            archiver,
            switcher,
            starts,
            probe,
            reminders,
            runs,
            shells,
            log,
            ask_log,
            hub,
            root,
            scratch,
        }
    }

    /// a client, its hello already read
    fn client(&self) -> Watcher {
        let watcher = Watcher(self.handle.connect());
        assert!(matches!(
            watcher.next(),
            Outbound::Hello {
                protocol: PROTOCOL,
                ..
            }
        ));
        watcher
    }

    /// the stdio client (FXMacroscope), its hello already read
    fn stdio(&self) -> Watcher {
        let watcher = Watcher(self.handle.connect_stdio());
        assert!(matches!(watcher.next(), Outbound::Hello { .. }));
        watcher
    }

    /// a remote client (over the network), its hello already read
    fn remote(&self) -> Watcher {
        let watcher = Watcher(self.handle.connect_remote());
        assert!(matches!(watcher.next(), Outbound::Hello { .. }));
        watcher
    }

    fn fake(&self, index: usize) -> Fake {
        self.spawner.spawned.lock().unwrap()[index].clone()
    }

    /// `client` starts an agent session at `ms`; returns its id and fake MICA
    fn start(&self, client: &Watcher) -> (String, Fake) {
        client.send(json!({"type":"start","req":"r","kind":"agent","location":"ms"}));
        let Outbound::Started { session, .. } = client.next() else {
            panic!("not started")
        };
        assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
        let fake = self.spawner.spawned.lock().unwrap().last().unwrap().clone();
        (session, fake)
    }

    fn shutdown(mut self) {
        self.handle.shutdown();
        self.hub.take().unwrap().join().unwrap();
    }

    /// shut down, keeping the root for the next rig
    fn shutdown_keeping_root(mut self) -> tempfile::TempDir {
        self.handle.shutdown();
        self.hub.take().unwrap().join().unwrap();
        std::mem::replace(&mut self.root, tempfile::tempdir().unwrap())
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.take() {
            self.handle.shutdown();
            let _ = hub.join();
        }
    }
}

/// the system gauge for every figure but the Mac's sleep: no assertion is taken and `pmset` is
/// never run (115019)
struct NoAssertion;

impl Gauge for NoAssertion {
    fn usage(&self, state_dir: &Path) -> Vec<UsageLimits> {
        super::resuming::SystemGauge.usage(state_dir)
    }

    fn thermal_level(&self) -> Option<u8> {
        super::resuming::SystemGauge.thermal_level()
    }

    fn watts(&self) -> Option<f64> {
        super::resuming::SystemGauge.watts()
    }
}

struct Watcher(ClientHandle);

impl Watcher {
    fn send(&self, request: Value) {
        self.0.send(&request);
    }

    /// the next line but the `session-updated`s (each test of summaries reads
    /// them with `line`)
    fn next(&self) -> Outbound {
        loop {
            match self.line() {
                Outbound::SessionUpdated { .. } => continue,
                line => return line,
            }
        }
    }

    /// the next `session-updated`, past anything else
    fn next_updated(&self) -> Outbound {
        loop {
            if let line @ Outbound::SessionUpdated { .. } = self.line() {
                return line;
            }
        }
    }

    /// the next line but the `pacing` (`tests::pacing` reads it raw), the
    /// `claude-accounts` (`tests::emergency` reads it raw), the
    /// `scheduled-prompts` (`tests::schedules`) and the sidebar's tree
    /// (`tests::nav`)
    /// (an agent's `output_at`, the clock's, is taken off a `session-updated`'s
    /// summary: the tests that compare summaries don't know the minute)
    fn line(&self) -> Outbound {
        let mut line = loop {
            match self.0.recv_timeout(WAIT).expect("a line within the wait") {
                // last-value lines a test reads raw when it wants them
                Outbound::Pacing(_)
                | Outbound::ClaudeAccounts(_)
                | Outbound::ScheduledPrompts { .. }
                | Outbound::NavRoot { .. }
                | Outbound::NavMicrospace { .. } => continue,
                line => break line,
            }
        };
        if let Outbound::SessionUpdated { summary, .. } = &mut line {
            if let Some(fields) = summary.as_object_mut() {
                fields.remove("output_at");
            }
        }
        line
    }

    /// nothing more arrives: a ping's pong is the next line (the hub works
    /// in order, so everything before it has been handled)
    fn quiet(&self) {
        self.send(json!({"type":"ping","req":"quiet"}));
        assert_eq!(
            self.next(),
            Outbound::Pong {
                req: Some("quiet".into())
            }
        );
    }

    fn event(&self) -> Value {
        match self.next() {
            Outbound::Event { payload, .. } => payload,
            other => panic!("not an event: {other:?}"),
        }
    }

    fn error(&self) -> String {
        match self.next() {
            Outbound::Error { message, .. } => message,
            other => panic!("not an error: {other:?}"),
        }
    }

    fn attach(&self, session: &str) {
        self.send(json!({"type":"attach","session":session}));
        assert!(matches!(self.next(), Outbound::Attached { .. }));
    }
}

fn prompt() -> Value {
    json!({"type":"prompt","percent":3,"time":"t","provider":"p","conversation":"t","cache_expires_at":null})
}

fn ending(session: &str, reason: EndReason) -> Outbound {
    Outbound::SessionEnding {
        session: session.into(),
        reason,
        replaced_by: None,
    }
}

fn ended(session: &str, reason: EndReason, code: Option<i32>) -> Outbound {
    Outbound::SessionEnded {
        session: session.into(),
        reason,
        code,
        replaced_by: None,
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_client_gets_hello_with_the_root_and_kinds() {
    let rig = Rig::new();
    let client = rig.handle.connect();
    let Some(Outbound::Hello {
        protocol,
        version,
        kinds,
        root,
        anonymous,
        client: id,
        host,
        color,
        agent_colors,
        agent_color_default,
        features,
    }) = client.recv_timeout(WAIT)
    else {
        panic!()
    };
    assert_eq!(protocol, PROTOCOL);
    assert_eq!(&*version, env!("CARGO_PKG_VERSION"));
    assert_eq!(
        kinds,
        ["agent", "mover", "resume", "terminal", "viewer", "editor"]
    );
    assert_eq!(
        root.as_deref(),
        Some(&*rig.root.path().display().to_string())
    );
    assert!(!anonymous);
    assert_eq!(id, client.id());
    assert_eq!(host, None, "none known: none said");
    assert_eq!(color, None, "none set: none said");
    assert!(agent_colors.is_empty(), "none pinned: none said");
    assert_eq!(agent_color_default, None, "none set: none said");
    assert_eq!(
        features,
        [
            "restart-agent",
            "stop-agent",
            "restart-folder-agent",
            "stop-folder-agent",
            "rename-conversation",
            "archive-conversation",
            "unpause",
            "dismiss",
            "place",
            "agent-packages",
            "new-agent-from-copy",
            "attach-agent",
            "pacing-set",
            "nav-tree",
            "emergency-on",
            "emergency-off",
            "agent-stop",
            "output-ticks",
            "mcp-token",
            "reminders",
            "reminder-calls",
            "reminder-switch",
            "processes",
            "process-control",
            "nav-levels",
            "resume-go-all",
            "prepare-cold",
            "red-alert"
        ]
    );
}

#[test]
fn hello_passes_the_window_colour_on_to_local_and_remote_clients_alike() {
    let rig = Rig::with(|settings| settings.color = Some("violet".into()));
    for client in [rig.handle.connect(), rig.handle.connect_remote()] {
        let Some(Outbound::Hello { color, .. }) = client.recv_timeout(WAIT) else {
            panic!()
        };
        assert_eq!(color.as_deref(), Some("violet"));
    }
}

#[test]
fn hello_passes_the_default_agent_colour_and_a_none_pin_on_to_every_client() {
    // 160949: `none` pins ride in the pin table; the default has its own field
    let rig = Rig::with(|settings| {
        settings.agent_colors =
            [("2026-11-05-100000+1100".to_owned(), "none".to_owned())].into();
        settings.agent_color_default = Some("none".into());
    });
    for client in [rig.handle.connect(), rig.handle.connect_remote()] {
        let Some(Outbound::Hello {
            agent_colors,
            agent_color_default,
            ..
        }) = client.recv_timeout(WAIT)
        else {
            panic!()
        };
        assert_eq!(agent_colors["2026-11-05-100000+1100"], "none");
        assert_eq!(agent_color_default.as_deref(), Some("none"));
    }
}

#[test]
fn hello_passes_the_agents_pinned_colours_on_to_local_and_remote_clients_alike() {
    // 072444: the pin table (`[macroscope.agent-colors]`) rides in `hello`
    let rig = Rig::with(|settings| {
        settings.agent_colors =
            [("2026-11-05-100000+1100".to_owned(), "teal".to_owned())].into();
    });
    for client in [rig.handle.connect(), rig.handle.connect_remote()] {
        let Some(Outbound::Hello { agent_colors, .. }) = client.recv_timeout(WAIT) else {
            panic!()
        };
        assert_eq!(
            agent_colors.get("2026-11-05-100000+1100").map(String::as_str),
            Some("teal")
        );
    }
    // none pinned: none sent
    let rig = Rig::with(|_| {});
    let Some(Outbound::Hello { agent_colors, .. }) = rig.handle.connect().recv_timeout(WAIT) else {
        panic!()
    };
    assert!(agent_colors.is_empty());
}

#[test]
fn the_sessions_harness_input_is_the_idle_prompts_harness_client() {
    assert_eq!(
        macroharness_sessions::agent::HARNESS_INPUT,
        macroharness_prompts::idle::HARNESS_CLIENT
    );
}

#[test]
fn hello_names_the_host_to_local_and_remote_clients_alike() {
    let mac = Host {
        id: Some("0123456789abcdef".into()),
        name: Some("My MacBook Air".into()),
    };
    let rig = Rig::with(|settings| settings.host = Some(mac.clone()));
    for client in [rig.handle.connect(), rig.handle.connect_remote()] {
        let Some(Outbound::Hello { host, .. }) = client.recv_timeout(WAIT) else {
            panic!()
        };
        assert_eq!(host.as_deref(), Some(&mac));
    }
    let line = serde_json::to_value(Outbound::Hello {
        protocol: PROTOCOL,
        version: "0".into(),
        kinds: vec![],
        root: Some("/m".into()),
        anonymous: false,
        client: 1,
        host: Some(Box::new(Host {
            id: None,
            name: Some("Air".into()),
        })),
        color: None,
        agent_colors: Default::default(),
        agent_color_default: None,
        features: vec![],
    })
    .unwrap();
    assert_eq!(
        line["host"],
        json!({"name":"Air"}),
        "an unread id is left out"
    );
}

#[test]
fn start_spawns_mica_at_the_location_and_tells_every_client() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"start","req":"r1","kind":"agent","location":"./ms/","payload":{"conversation":"tabs"}}));
    assert_eq!(
        a.next(),
        Outbound::Started {
            req: Some("r1".into()),
            session: "s1".into(),
            kind: "agent".into(),
            location: "ms".into(),
            pid: Some(FAKE_PID)
        }
    );
    let announced = Outbound::SessionStarted {
        session: "s1".into(),
        kind: "agent".into(),
        location: "ms".into(),
        // before MICA's first state
        summary: Some(Box::new(json!({"status":"starting"}))),
    };
    assert_eq!(a.next(), announced);
    assert_eq!(b.next(), announced);

    let fake = rig.fake(0);
    assert_eq!(
        fake.launch,
        Launch {
            program: "fake-mica".into(),
            args: vec!["tabs".into()],
            dir: rig.root.path().join("ms"),
            env: vec![],
            pty: None,
        }
    );
    assert_eq!(fake.events.session(), "s1");

    b.send(json!({"type":"list","req":"l"}));
    let listed = SessionInfo {
        session: "s1".into(),
        kind: "agent".into(),
        location: "ms".into(),
        watchers: 1,
        pid: Some(FAKE_PID),
        summary: Some(json!({"status":"starting"})),
    };
    assert_eq!(
        b.next(),
        Outbound::Sessions {
            req: Some("l".into()),
            sessions: vec![listed]
        }
    );
}

/// a location reached through a link is no location, and a `.microspace`
/// that is a link makes no microspace: a start there, or a listing of its
/// conversations, is refused and nothing is spawned
#[test]
fn a_linked_location_or_microspace_is_refused() {
    use std::os::unix::fs::symlink;
    let rig = Rig::new();
    let root = rig.root.path();
    let outside = tempfile::tempdir().unwrap();
    symlink(root.join("ms"), root.join("linked")).unwrap();
    symlink(outside.path(), root.join("out")).unwrap();
    std::fs::create_dir(root.join("fake")).unwrap();
    symlink(root.join("ms/.microspace"), root.join("fake/.microspace")).unwrap();
    let client = rig.client();
    for (kind, location) in [("agent", "linked"), ("terminal", "linked/docs"), ("terminal", "out")] {
        client.send(json!({"type":"start","kind":kind,"location":location}));
        let error = client.error();
        assert!(
            error.starts_with(&format!("location {location:?} is outside the macrospace: "))
                && error.contains("is a link (to "),
            "{error}"
        );
    }
    client.send(json!({"type":"start","kind":"agent","location":"fake"}));
    assert_eq!(
        client.error(),
        format!(
            "{} is not a microspace (it has no .microspace/)",
            root.join("fake").display()
        )
    );
    client.send(json!({"type":"conversations","location":"fake"}));
    assert_eq!(client.error(), "fake is not a microspace");
    assert!(rig.spawner.spawned.lock().unwrap().is_empty());
}

#[test]
fn start_refuses_bad_kinds_locations_and_launches() {
    let rig = Rig::new();
    let client = rig.client();
    let refusals = [
        (
            json!({"type":"start","kind":"notebook","location":"ms"}),
            "unknown session kind \"notebook\" (this harness starts: agent, audit, mover, resume, terminal, viewer, editor)",
        ),
        // the old Reports kind is gone (the audit trail took it over)
        (
            json!({"type":"start","kind":"reports","location":"."}),
            "unknown session kind \"reports\" (this harness starts: agent, audit, mover, resume, terminal, viewer, editor)",
        ),
        (
            json!({"type":"start","kind":"agent","location":"../elsewhere"}),
            "location \"../elsewhere\" is not a folder within the macrospace",
        ),
        (
            json!({"type":"start","kind":"agent","location":"/ms"}),
            "location \"/ms\" is not a folder within the macrospace",
        ),
        (
            json!({"type":"start","kind":"agent","location":"nope"}),
            "location \"nope\" is not a folder",
        ),
        (
            json!({"type":"start","kind":"agent","location":"file"}),
            "location \"file\" is not a folder",
        ),
    ];
    for (request, message) in refusals {
        client.send(request);
        assert_eq!(client.error(), message);
    }
    client.send(json!({"type":"start","req":"r","kind":"agent","location":"ms/docs"}));
    assert_eq!(
        client.next(),
        Outbound::error(
            Some("r".into()),
            None,
            format!(
                "{} is not a microspace (it has no .microspace/)",
                rig.root.path().join("ms/docs").display()
            )
        )
    );

    rig.spawner.fail.store(true, Ordering::SeqCst);
    client.send(json!({"type":"start","kind":"agent","location":"ms"}));
    assert_eq!(client.error(), "can't run fake-mica: no such file");

    client.send(json!({"type":"list"}));
    assert_eq!(
        client.next(),
        Outbound::Sessions {
            req: None,
            sessions: vec![]
        }
    );
    assert!(rig.spawner.spawned.lock().unwrap().is_empty());
}

/// the folder this test binary's warn log goes to: every thread's `tracing`
/// events at warn and above, as the harness logs them (the hub runs on a thread
/// of its own, so a scoped subscriber would miss it)
fn warn_log() -> &'static std::path::Path {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let options = microprotocol_log::Options::new(microprotocol_log::Level::Warning);
        tracing::subscriber::set_global_default(microprotocol_log::subscriber(dir.path(), options))
            .expect("one log subscriber per test binary");
        dir
    })
    .path()
}

/// the warn log's lines that hold `text`
fn warned(text: &str) -> Vec<String> {
    let mut lines = vec![];
    for entry in std::fs::read_dir(warn_log()).unwrap().flatten() {
        // the log files only, not the link to the current one
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        lines.extend(content.lines().filter(|line| line.contains(text)).map(String::from));
    }
    lines
}

#[test]
fn a_refused_attach_is_logged() {
    warn_log();
    let rig = Rig::new();
    let a = rig.client();
    let (session, _fake) = rig.start(&a);
    a.send(json!({"type":"attach","req":"twice-attached","session":session}));
    assert_eq!(a.error(), "already attached to s1");

    let lines = warned("(req twice-attached) refused: already attached");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(" to s1 "), "{}", lines[0]);
    assert!(lines[0].contains("attach of client "), "{}", lines[0]);
}

#[test]
fn a_start_that_waited_in_the_queue_is_logged_and_other_requests_are_not() {
    warn_log();
    let rig = Rig::new();
    let a = rig.client();
    let old = Instant::now() - Duration::from_secs(11);
    let send = |line: String| {
        rig.handle
            .tx
            .send(HubMsg::Line {
                client: a.0.id(),
                line,
                at: old,
            })
            .unwrap();
    };
    send(json!({"type":"start","req":"slow-q-start","kind":"nope","location":"x"}).to_string());
    send(json!({"type":"list","req":"slow-q-list"}).to_string());
    // the hub handles lines in order: the pong comes after both
    a.send(json!({"type":"ping","req":"after"}));
    loop {
        if matches!(a.next(), Outbound::Pong { .. }) {
            break;
        }
    }
    let lines = warned("request start (req slow-q-start, client");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("taken after 11"), "{}", lines[0]);
    assert!(warned("slow-q-list").is_empty());
}

#[test]
fn requests_on_unknown_or_unwatched_sessions_are_refused() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    for verb in ["attach", "detach", "stop"] {
        a.send(json!({"type":verb,"req":verb,"session":"s9"}));
        assert_eq!(
            a.next(),
            Outbound::error(Some(verb.into()), Some("s9"), "no session s9")
        );
    }
    a.send(json!({"type":"input","session":"s9","payload":"interrupt"}));
    assert_eq!(a.error(), "no session s9");

    let (session, fake) = rig.start(&a);
    b.next(); // session-started
    b.send(json!({"type":"input","session":session,"payload":"interrupt"}));
    assert_eq!(b.error(), "not attached to s1");
    b.send(json!({"type":"detach","session":session}));
    assert_eq!(b.error(), "not attached to s1");
    a.send(json!({"type":"attach","session":session}));
    assert_eq!(a.error(), "already attached to s1");
    assert!(fake.received().is_empty());

    a.0.send_line("{");
    assert!(a.error().starts_with("not a JSON line"));
    a.send(json!({"type":"start","kind":"agent"}));
    assert!(a.error().starts_with("not a request"));
}

#[test]
fn mica_lines_fan_out_to_every_watcher() {
    let rig = Rig::new();
    let (a, b, c) = (rig.client(), rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    c.next(); // session-started
    b.attach(&session);

    fake.says(json!({"type":"title","activity":"idle"}));
    let event = Outbound::Event {
        session: session.clone(),
        payload: json!({"type":"title","activity":"idle"}),
    };
    assert_eq!(a.next(), event);
    assert_eq!(b.next(), event);

    fake.events.stderr("a warning");
    fake.events.line("not json");
    fake.events.line("   ");
    for watcher in [&a, &b] {
        assert_eq!(
            watcher.next(),
            Outbound::Diagnostic {
                session: session.clone(),
                text: "a warning".into()
            }
        );
        assert_eq!(
            watcher.next(),
            Outbound::Diagnostic {
                session: session.clone(),
                text: "not json".into()
            }
        );
        watcher.quiet();
    }
    c.quiet(); // not a watcher: nothing of the session's traffic

    // a newer MICA's line passes through whole
    let newer = json!({"type":"replay-begin","conversation":"tabs","why":"request","extra":[1,2]});
    fake.says(newer.clone());
    assert_eq!(a.event(), newer);
    assert_eq!(b.event(), newer);
}

#[test]
fn input_goes_to_mica_and_the_first_answer_wins() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    b.attach(&session);

    fake.says(prompt());
    assert_eq!(a.event(), prompt());
    assert_eq!(b.event(), prompt());

    b.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"from b"}}));
    a.send(json!({"type":"input","req":"late","session":session,"payload":{"type":"line","text":"from a"}}));
    let resolved = Outbound::GateResolved {
        session: session.clone(),
        gate: "prompt".into(),
    };
    assert_eq!(b.next(), resolved);
    assert_eq!(a.next(), resolved);
    assert_eq!(
        a.next(),
        Outbound::error(
            Some("late".into()),
            Some(&session),
            "the `prompt` gate was already answered"
        )
    );
    assert_eq!(fake.received(), [r#"{"type":"line","text":"from b"}"#]);

    // an approval: the first decision wins too
    fake.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.event();
    b.event();
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    b.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"n"}}));
    let resolved = Outbound::GateResolved {
        session: session.clone(),
        gate: "approve".into(),
    };
    assert_eq!(a.next(), resolved);
    assert_eq!(b.next(), resolved);
    assert_eq!(b.error(), "the `approve` gate was already answered");
    assert_eq!(fake.received()[1], r#"{"type":"decision","answer":"y"}"#);

    // an interrupt with no gate open goes straight through, resolving nothing
    a.send(json!({"type":"input","session":session,"payload":"interrupt"}));
    a.quiet();
    b.quiet();
    assert_eq!(fake.received()[2], "interrupt");
}

#[test]
fn a_watcher_before_micas_hello_gets_the_last_values_and_the_gate_with_no_replay() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    fake.says(json!({"type":"title","activity":"idle"}));
    fake.says(prompt());
    for _ in 0..2 {
        a.event();
    }

    b.send(json!({"type":"attach","req":"r","session":session}));
    assert_eq!(
        b.next(),
        Outbound::Attached {
            req: Some("r".into()),
            session: session.clone(),
            kind: "agent".into(),
            location: "ms".into()
        }
    );
    assert_eq!(b.event(), json!({"type":"title","activity":"idle"}));
    assert_eq!(b.event(), prompt());
    b.quiet();
    assert!(
        fake.received().is_empty(),
        "no replay asked before MICA's hello: its start bracket is everyone's"
    );

    // and can answer it
    b.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"hi"}}));
    assert!(matches!(b.next(), Outbound::GateResolved { .. }));
    assert_eq!(fake.received(), [r#"{"type":"line","text":"hi"}"#]);
}

#[test]
fn detach_leaves_the_session_to_the_others_and_the_last_one_out_ends_it() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    b.attach(&session);

    a.send(json!({"type":"detach","req":"d","session":session}));
    assert_eq!(
        a.next(),
        Outbound::Detached {
            req: Some("d".into()),
            session: session.clone()
        }
    );
    a.quiet();
    assert!(!fake.closed());

    fake.says(json!({"type":"thinking-dot"}));
    assert_eq!(b.event(), json!({"type":"thinking-dot"}));
    a.quiet(); // detached: no more traffic

    b.send(json!({"type":"detach","session":session}));
    assert_eq!(
        b.next(),
        Outbound::Detached {
            req: None,
            session: session.clone()
        }
    );
    assert_eq!(b.next(), ending(&session, EndReason::LastWatcherLeft));
    assert_eq!(a.next(), ending(&session, EndReason::LastWatcherLeft));
    assert!(fake.closed());
    // ended only once it has exited
    a.quiet();
    fake.events.exited(Some(0));
    let gone = ended(&session, EndReason::LastWatcherLeft, Some(0));
    assert_eq!(b.next(), gone);
    assert_eq!(a.next(), gone);
    b.send(json!({"type":"list"}));
    assert_eq!(
        b.next(),
        Outbound::Sessions {
            req: None,
            sessions: vec![]
        }
    );
}

#[test]
fn stop_ends_it_for_everyone_and_kills_what_outlasts_the_timeout() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(100));
    let (a, b, c) = (rig.client(), rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    c.next();
    b.attach(&session);

    // any client may stop it, watcher or not
    c.send(json!({"type":"stop","req":"x","session":session}));
    assert_eq!(
        c.next(),
        Outbound::Stopped {
            req: Some("x".into()),
            session: session.clone()
        }
    );
    for client in [&a, &b, &c] {
        assert_eq!(client.next(), ending(&session, EndReason::Stopped));
    }
    assert!(fake.closed(), "its input is closed at once");
    // ended once the kill has taken it (the fake's kill exits it, by a signal)
    for client in [&a, &b, &c] {
        assert_eq!(client.next(), ended(&session, EndReason::Stopped, None));
    }
    assert!(fake.killed());

    // its late lines go nowhere; another exit is not a second ending
    fake.says(json!({"type":"thinking-dot"}));
    fake.events.exited(Some(0));
    a.quiet();
    a.send(json!({"type":"input","session":session,"payload":"interrupt"}));
    assert_eq!(a.error(), "no session s1");
}

#[test]
fn an_instance_that_exits_promptly_is_never_killed() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(50));
    let a = rig.client();
    let (session, fake) = rig.start(&a);
    a.send(json!({"type":"stop","session":session}));
    a.next();
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    fake.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    a.quiet();
    thread::sleep(Duration::from_millis(150));
    a.quiet();
    assert!(!fake.killed());
}

#[test]
fn a_deleted_conversation_ends_its_session_with_its_own_reason() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    // the event is relayed, then the session ends at once, for everyone
    let deleted =
        json!({"type":"conversation-deleted","conversation":"2026-11-11-101500+1100-scratch"});
    fake.says(deleted.clone());
    assert_eq!(a.event(), deleted);
    let going = ending(&session, EndReason::ConversationDeleted);
    assert_eq!(a.next(), going);
    assert_eq!(b.next(), going);
    assert!(fake.closed(), "MICA's input is closed");
    // MICA exits after it: the end keeps the reason
    fake.events.exited(Some(0));
    let gone = ended(&session, EndReason::ConversationDeleted, Some(0));
    assert_eq!(a.next(), gone);
    assert_eq!(b.next(), gone);
    assert_eq!(
        serde_json::to_value(&gone).unwrap()["reason"],
        json!("conversation-deleted")
    );
}

#[test]
fn mica_exiting_ends_the_session() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    fake.says(json!({"type":"notice","text":"Bye","voice":"harness","blank_after":false}));
    a.event();
    fake.events.exited(Some(0));
    let gone = Outbound::SessionEnded {
        session: session.clone(),
        reason: EndReason::Exited,
        code: Some(0),
        replaced_by: None,
    };
    assert_eq!(a.next(), gone);
    assert_eq!(b.next(), gone);
    assert!(!fake.closed(), "nothing left to close");
    a.send(json!({"type":"list"}));
    assert_eq!(
        a.next(),
        Outbound::Sessions {
            req: None,
            sessions: vec![]
        }
    );
}

#[test]
fn a_silent_drop_counts_as_gone_only_after_the_grace_period() {
    let grace = Duration::from_millis(300);
    let rig = Rig::with(|settings| settings.grace = grace);
    let (a, b) = (rig.client(), rig.client());
    let (one, fake_one) = rig.start(&a);
    b.next();
    let (two, fake_two) = rig.start(&a);
    b.next();
    b.attach(&one);

    let dropped = Instant::now();
    a.0.input.lose();
    // within the grace period, a's sessions carry on
    b.quiet();
    assert!(
        dropped.elapsed() < grace,
        "the check ran too late to mean anything"
    );
    assert!(!fake_one.closed() && !fake_two.closed());

    // after it: a has detached; `two` (a's alone) ends, `one` carries on for b
    assert_eq!(b.next(), ending(&two, EndReason::LastWatcherLeft));
    assert!(dropped.elapsed() >= grace);
    assert!(fake_two.closed());
    assert!(!fake_one.closed());
    b.send(json!({"type":"list"}));
    let listed = SessionInfo {
        session: one.clone(),
        kind: "agent".into(),
        location: "ms".into(),
        watchers: 1,
        pid: Some(FAKE_PID),
        summary: Some(json!({"status":"starting"})),
    };
    assert_eq!(
        b.next(),
        Outbound::Sessions {
            req: None,
            sessions: vec![listed]
        }
    );

    // a's lines after it is gone are ignored: it would have to connect again
    a.send(json!({"type":"ping"}));
    b.quiet();
}

#[test]
fn a_client_back_within_the_grace_period_keeps_its_sessions() {
    let grace = Duration::from_millis(200);
    let rig = Rig::with(|settings| settings.grace = grace);
    let a = rig.client();
    let (session, fake) = rig.start(&a);
    a.0.input.lose();
    // lost: lines to it still go to its transport, which keeps what it can
    fake.says(json!({"type":"thinking-dot"}));
    assert_eq!(a.event(), json!({"type":"thinking-dot"}));
    thread::sleep(grace / 2);
    a.quiet(); // a line from it: it is back
    thread::sleep(grace);
    a.quiet();
    assert!(!fake.closed());
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!()
    };
    assert_eq!(sessions[0].session, session);
}

#[test]
fn past_the_bound_on_lost_clients_the_one_lost_longest_goes_at_once() {
    let rig = Rig::with(|settings| settings.max_lost = 2);
    let mac = rig.client();
    let mut phones = Vec::new();
    for _ in 0..3 {
        let phone = rig.client();
        let (session, fake) = rig.start(&phone);
        assert!(matches!(mac.next(), Outbound::SessionStarted { .. }));
        phones.push((phone, session, fake));
    }
    // two lost: within the bound, and well within the grace, all hold on
    phones[0].0 .0.input.lose();
    phones[1].0 .0.input.lose();
    mac.quiet();
    // a third: the first lost goes now, and its session (its alone) with it
    phones[2].0 .0.input.lose();
    assert_eq!(mac.next(), ending(&phones[0].1, EndReason::LastWatcherLeft));
    assert!(matches!(mac.next(), Outbound::SessionEnded { .. }));
    mac.quiet();
    assert!(phones[0].2.closed());
    assert!(!phones[1].2.closed() && !phones[2].2.closed());
    // one back is no longer lost: the next one lost fits again
    phones[1].0.send(json!({"type":"ping"}));
    let fourth = rig.client();
    let (_, fake) = rig.start(&fourth);
    assert!(matches!(mac.next(), Outbound::SessionStarted { .. }));
    fourth.0.input.lose();
    mac.quiet();
    assert!(!fake.closed() && !phones[2].2.closed());
}

#[test]
fn a_client_back_after_a_drop_gets_each_sessions_catch_up_again() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, fake) = rig.start(&a);
    fake.says(prompt());
    assert_eq!(a.event(), prompt());
    a.0.input.lose();
    fake.says(json!({"type":"thinking-dot"}));
    assert_eq!(a.event(), json!({"type":"thinking-dot"}));
    a.0.input.resume();
    // as for a late watcher: attached, with no req, then the catch-up
    assert_eq!(
        a.next(),
        Outbound::Attached {
            req: None,
            session: session.clone(),
            kind: "agent".into(),
            location: "ms".into(),
        }
    );
    assert_eq!(a.event(), prompt());
    a.quiet();
    // and its lines flow again
    fake.says(json!({"type":"thinking-dot"}));
    assert_eq!(a.event(), json!({"type":"thinking-dot"}));
}

#[test]
fn a_client_resent_what_it_missed_is_back_with_no_catch_up() {
    let grace = Duration::from_millis(200);
    let rig = Rig::with(|settings| settings.grace = grace);
    let a = rig.client();
    let (_, fake) = rig.start(&a);
    a.0.input.lose();
    fake.says(json!({"type":"thinking-dot"}));
    assert_eq!(a.event(), json!({"type":"thinking-dot"}));
    a.0.input.resume_without_catch_up();
    a.quiet();
    // and it is back for good: past the grace, its session carries on
    thread::sleep(grace + grace / 2);
    a.quiet();
    assert!(!fake.closed());
}

#[test]
fn a_clean_close_detaches_at_once() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    a.0.input.close();
    assert_eq!(b.next(), ending(&session, EndReason::LastWatcherLeft));
    assert!(fake.closed());
}

#[test]
fn shutdown_ends_every_session_and_waits_for_the_instances() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(100));
    let a = rig.client();
    let (one, fake_one) = rig.start(&a);
    let (two, fake_two) = rig.start(&a);
    // one exits when told; two never does
    let exits = fake_one.clone();
    let closer = thread::spawn(move || {
        wait_for("the close", || exits.closed());
        exits.events.exited(Some(0));
    });

    let started = Instant::now();
    rig.shutdown();
    closer.join().unwrap();
    assert!(fake_one.closed() && fake_two.closed());
    assert!(!fake_one.killed(), "it exited by itself");
    assert!(fake_two.killed(), "it outlasted the stop timeout");
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert_eq!(a.next(), ending(&one, EndReason::Shutdown));
    assert_eq!(a.next(), ending(&two, EndReason::Shutdown));
    assert_eq!(a.next(), ended(&one, EndReason::Shutdown, Some(0)));
    assert_eq!(a.next(), ended(&two, EndReason::Shutdown, None));
}

#[test]
fn an_instance_never_seen_to_exit_is_never_called_ended() {
    // a kill that doesn't take: ending, never ended
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(20));
    let a = rig.client();
    let (session, fake) = rig.start(&a);
    fake.stubborn.store(true, Ordering::SeqCst);
    a.send(json!({"type":"stop","session":session}));
    a.next();
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    wait_for("the kill", || fake.killed());
    a.quiet();
}

#[test]
fn an_agent_runs_at_the_root_told_its_cwd_and_keeps_its_location() {
    let rig = Rig::new();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"agent","location":"ms","payload":{"cwd":"./docs/"}}));
    let Outbound::Started { location, .. } = a.next() else {
        panic!("not started")
    };
    assert_eq!(location, "ms");
    // MICA takes its launch directory as the microspace root
    let mica = rig.fake(0);
    assert_eq!(mica.launch.dir, rig.root.path().join("ms"));
    assert_eq!(mica.launch.args, ["--cwd", "docs", "-"]);

    a.send(json!({"type":"start","req":"r","kind":"agent","location":"ms","payload":{"cwd":".."}}));
    a.next(); // the first one's session-started
    assert_eq!(
        a.next(),
        Outbound::error(
            Some("r".into()),
            None,
            "cwd \"..\" is outside the microspace"
        )
    );
}

#[test]
fn a_kill_target_is_reaped_while_the_hub_waits_on_nothing_else() {
    // the hub must wake for a stop timeout even when no message comes
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(50));
    let a = rig.client();
    let (session, fake) = rig.start(&a);
    a.send(json!({"type":"stop","session":session}));
    wait_for("the kill", || fake.killed());
}

// --- replays and the shell gate, through the hub

fn replaying_hello() -> Value {
    json!({"type":"hello","protocol":2,"version":"1.69.0","features":["replay-requests","live-entries"]})
}

fn bracket(fake: &Fake, tag: Option<&str>, reason: &str) {
    let mut begin =
        json!({"type":"history-begin","conversation":"2026-11-07-101010+1100","reason":reason});
    if let Some(tag) = tag {
        begin["tag"] = json!(tag);
    }
    fake.says(begin);
    fake.says(json!({"type":"history","entry":{"kind":"user","seq":1,"at":"2026-11-07T10:10:10+11:00","text":"hi"}}));
    fake.says(json!({"type":"history-done","omitted":0}));
}

fn types(watcher: &Watcher, n: usize) -> Vec<String> {
    (0..n)
        .map(|_| watcher.event()["type"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_late_watcher_gets_the_state_then_its_own_replay_then_the_gate() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    fake.says(replaying_hello());
    fake.says(json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-07-101010+1100"}));
    bracket(&fake, None, "start");
    fake.says(prompt());
    assert_eq!(
        types(&a, 6),
        [
            "hello",
            "conversation-changed",
            "history-begin",
            "history",
            "history-done",
            "prompt"
        ]
    );

    b.attach(&session);
    assert_eq!(b.event(), replaying_hello());
    assert_eq!(b.event()["type"], "conversation-changed");
    b.quiet();
    assert_eq!(fake.received(), [r#"{"type":"replay","tag":"maha-1"}"#]);

    bracket(&fake, Some("maha-1"), "request");
    let begin = b.event();
    assert_eq!(begin["reason"], "request");
    assert_eq!(
        begin.get("tag"),
        None,
        "the harness's own tag goes no further"
    );
    assert_eq!(types(&b, 3), ["history", "history-done", "prompt"]);
    a.quiet(); // none of b's replay reaches a
}

#[test]
fn a_watchers_replay_more_comes_back_to_it_alone_with_its_tag() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    fake.says(replaying_hello());
    a.event();
    b.attach(&session);
    b.event();
    bracket(&fake, Some("maha-1"), "request");
    types(&b, 3);

    a.send(json!({"type":"input","session":session,"payload":{"type":"replay-more","before":9,"tag":"scroll-1"}}));
    a.quiet();
    assert_eq!(
        fake.received()[1],
        r#"{"type":"replay-more","before":9,"tag":"maha-2"}"#
    );
    bracket(&fake, Some("maha-2"), "more");
    assert_eq!(a.event()["tag"], "scroll-1");
    assert_eq!(types(&a, 2), ["history", "history-done"]);
    b.quiet();

    // a switch's replay is everyone's
    bracket(&fake, None, "switch");
    assert_eq!(types(&a, 3), ["history-begin", "history", "history-done"]);
    assert_eq!(types(&b, 3), ["history-begin", "history", "history-done"]);
}

#[test]
fn the_shell_gate_reaches_only_its_submitter() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    b.next();
    b.attach(&session);
    fake.says(prompt());
    a.event();
    b.event();
    b.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"$ls"}}));
    a.next(); // gate-resolved
    b.next();

    let shell = json!({"type":"shell","command":"ls","shared":false,"cwd":"."});
    fake.says(shell.clone());
    assert_eq!(b.event(), shell);
    a.quiet();
    a.send(json!({"type":"input","session":session,"payload":{"type":"eof"}}));
    assert_eq!(
        a.error(),
        "the `shell` gate is for the watcher who submitted its line"
    );

    // its submitter leaving answers it: nothing runs
    b.send(json!({"type":"detach","session":session}));
    b.next();
    a.quiet();
    assert_eq!(fake.received().last().unwrap(), r#"{"type":"eof"}"#);
}

// --- the mover

#[test]
fn the_mover_runs_over_the_root_and_a_second_start_joins_it() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"start","req":"m","kind":"mover","location":"."}));
    let Outbound::Started {
        session, location, ..
    } = a.next()
    else {
        panic!("not started")
    };
    assert_eq!(location, ".");
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    b.next(); // session-started
    let fake = rig.fake(0);
    assert_eq!(
        fake.launch,
        Launch {
            program: "fake-macromail".into(),
            args: vec![
                "run".into(),
                "-r".into(),
                rig.root.path().display().to_string(),
                "--log-level".into(),
                "info".into(),
            ],
            dir: rig.root.path().to_path_buf(),
            env: vec![],
            pty: None,
        }
    );

    let hello = json!({"type":"hello","version":"0.9.0","protocol":1,"interval_seconds":1.0});
    let held = json!({"type":"held","id":"m1.md","path":"/x/m1.md","reason":"unknown-address"});
    fake.says(hello.clone());
    fake.says(held.clone());
    assert_eq!(a.event(), hello);
    assert_eq!(a.event(), held);

    // b starts one too: it joins a's, with the mover's state so far
    b.send(json!({"type":"start","req":"again","kind":"mover","location":"./"}));
    assert_eq!(
        b.next(),
        Outbound::Attached {
            req: Some("again".into()),
            session: session.clone(),
            kind: "mover".into(),
            location: ".".into()
        }
    );
    assert_eq!(b.event(), hello);
    assert_eq!(b.event(), held);
    b.quiet();
    a.quiet();
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1, "one mover");

    // either may ask it something
    b.send(json!({"type":"input","session":session,"payload":{"type":"collect-deliver"}}));
    b.quiet();
    assert_eq!(fake.received(), [r#"{"type":"collect-deliver"}"#]);

    // a start from a watcher already there is refused, as an attach would be
    a.send(json!({"type":"start","req":"x","kind":"mover","location":"."}));
    assert_eq!(
        a.next(),
        Outbound::error(
            Some("x".into()),
            Some(&session),
            format!("already attached to {session}")
        )
    );
}

#[test]
fn a_mover_that_exits_ends_its_session_and_the_next_start_is_a_new_one() {
    let rig = Rig::new();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"mover","location":"."}));
    let Outbound::Started { session, .. } = a.next() else {
        panic!("not started")
    };
    a.next(); // session-started
    rig.fake(0).events.exited(Some(1));
    assert_eq!(a.next(), ended(&session, EndReason::Exited, Some(1)));

    // not restarted by the harness: a client starts another
    a.quiet();
    a.send(json!({"type":"start","kind":"mover","location":"."}));
    let Outbound::Started { session: next, .. } = a.next() else {
        panic!("not started")
    };
    assert_ne!(next, session);
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 2);
}

#[test]
fn a_mover_starts_only_at_the_root() {
    let rig = Rig::new();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"mover","location":"ms"}));
    assert_eq!(
        a.error(),
        "a mover session's location is the macrospace root (\".\"), not \"ms\""
    );
    a.send(json!({"type":"start","kind":"mover","location":".","payload":{"interval":1}}));
    assert!(a.error().starts_with("bad mover start payload"));
    assert!(rig.spawner.spawned.lock().unwrap().is_empty());
}

// --- terminals

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn size_event(rows: u16, cols: u16, control: bool) -> Value {
    json!({"type":"size","rows":rows,"cols":cols,"control":control})
}

/// `client` starts a terminal at `ms`; returns its id and its fake shell
fn start_terminal(rig: &Rig, client: &Watcher, payload: Value) -> (String, Fake) {
    client.send(json!({"type":"start","kind":"terminal","location":"ms","payload":payload}));
    let Outbound::Started { session, kind, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(kind, "terminal");
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    let fake = rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
    (session, fake)
}

#[test]
fn a_terminal_runs_the_shell_on_a_pty_and_its_starter_controls_the_size() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = start_terminal(&rig, &a, json!({"rows":30,"cols":100,"cwd":"docs"}));
    assert_eq!(a.event(), size_event(30, 100, true));
    b.next(); // session-started
    b.quiet(); // not a watcher: no size
    assert_eq!(
        fake.launch,
        Launch {
            program: "fake-shell".into(),
            args: vec!["-l".into()],
            dir: rig.root.path().join("ms/docs"),
            env: vec![
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
            ],
            pty: Some(macroharness_process::TermSize {
                rows: 30,
                cols: 100
            }),
        }
    );

    // its output goes to every watcher; a late one gets the size and the redraw first
    fake.says(json!({"type":"output","data":b64(b"$ echo hi\r\nhi\r\n$ ")}));
    a.event();
    b.attach(&session);
    assert_eq!(b.event(), size_event(30, 100, false));
    let redraw = b.event();
    assert_eq!(redraw["type"], "output");
    b.quiet();
    fake.says(json!({"type":"output","data":b64(b"l")}));
    assert_eq!(a.event(), json!({"type":"output","data":b64(b"l")}));
    assert_eq!(b.event(), json!({"type":"output","data":b64(b"l")}));

    // keystrokes from either go down
    b.send(json!({"type":"input","session":session,"payload":{"type":"input","data":b64(b"s\r")}}));
    b.quiet();
    assert_eq!(
        fake.received(),
        [json!({"type":"input","data":b64(b"s\r")}).to_string()]
    );
}

#[test]
fn the_size_follows_its_controller_and_anyone_may_take_control() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = start_terminal(&rig, &a, Value::Null);
    a.event(); // size, in control
    b.next();
    b.attach(&session);
    b.event(); // size
    b.event(); // redraw

    // b isn't in control: its resize is refused
    b.send(json!({"type":"input","req":"r","session":session,"payload":{"type":"resize","rows":10,"cols":10}}));
    assert_eq!(
        b.error(),
        "only the watcher in control sizes the terminal: send `take-control` first"
    );

    // a's resize goes down, and both are told
    a.send(
        json!({"type":"input","session":session,"payload":{"type":"resize","rows":40,"cols":90}}),
    );
    assert_eq!(a.event(), size_event(40, 90, true));
    assert_eq!(b.event(), size_event(40, 90, false));

    // b takes control at its own size
    b.send(json!({"type":"input","session":session,"payload":{"type":"take-control","rows":20,"cols":50}}));
    assert_eq!(b.event(), size_event(20, 50, true));
    assert_eq!(a.event(), size_event(20, 50, false));
    assert_eq!(
        fake.received(),
        [
            r#"{"type":"resize","rows":40,"cols":90}"#,
            r#"{"type":"resize","rows":20,"cols":50}"#,
        ]
    );

    // b leaves: the size stays, and a, still attached, has control at once
    b.send(json!({"type":"detach","session":session}));
    b.next();
    assert_eq!(a.event(), size_event(20, 50, true));
    a.send(json!({"type":"input","session":session,"payload":{"type":"take-control"}}));
    assert_eq!(a.event(), size_event(20, 50, true));
    a.quiet();
    assert_eq!(fake.received().len(), 2, "nothing more went down");
}

#[test]
fn a_shell_that_exits_ends_its_terminal_with_its_code() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, fake) = start_terminal(&rig, &a, Value::Null);
    a.event();
    fake.events.exited(Some(130));
    assert_eq!(a.next(), ended(&session, EndReason::Exited, Some(130)));
}

#[test]
fn a_terminal_start_is_refused_for_a_bad_size_or_cwd() {
    let rig = Rig::new();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"terminal","location":"ms","payload":{"rows":0}}));
    assert_eq!(
        a.error(),
        "a terminal has 1 to 1000 rows and columns, not 0x80"
    );
    a.send(json!({"type":"start","kind":"terminal","location":"ms","payload":{"cwd":"../.."}}));
    assert_eq!(a.error(), "cwd \"../..\" is outside the location");
    // any folder will do: it needn't be a microspace
    a.send(json!({"type":"start","kind":"terminal","location":"ms/docs"}));
    assert!(matches!(a.next(), Outbound::Started { .. }));
}

// --- sharing

#[test]
fn share_turns_the_listener_on_and_says_the_port() {
    let rig = Rig::new();
    let a = rig.client();
    a.send(json!({"type":"share","req":"r1","token":"t0k"}));
    assert_eq!(
        a.next(),
        Outbound::Shared {
            req: Some("r1".into()),
            port: 49152
        }
    );
    // again, on the same port or none: a new token, the same listener
    a.send(json!({"type":"share","port":49152,"token":"t1k"}));
    assert_eq!(
        a.next(),
        Outbound::Shared {
            req: None,
            port: 49152
        }
    );
    a.send(json!({"type":"share","port":8080,"token":"t2k"}));
    assert_eq!(a.error(), "already sharing on port 49152: unshare first");
    a.send(json!({"type":"share","token":""}));
    assert_eq!(a.error(), "a share needs a token");
    a.send(json!({"type":"unshare","req":"r2"}));
    assert_eq!(
        a.next(),
        Outbound::Unshared {
            req: Some("r2".into())
        }
    );
    // the reply goes before the listener is turned off: wait for the rest
    a.quiet();
    assert_eq!(
        rig.network.calls(),
        [
            "share None t0k",
            "share Some(49152) t1k",
            "share Some(8080) t2k",
            "unshare"
        ]
    );
}

#[test]
fn a_remote_client_may_not_share_or_unshare() {
    let rig = Rig::new();
    let phone = rig.remote();
    phone.send(json!({"type":"share","req":"r","port":1234,"token":"x"}));
    assert_eq!(phone.error(), "a remote client can't share");
    phone.send(json!({"type":"unshare"}));
    assert_eq!(phone.error(), "a remote client can't unshare");
    phone.quiet();
    assert!(rig.network.calls().is_empty());
}

#[test]
fn a_remote_client_may_not_start_a_terminal_but_may_start_an_agent() {
    let rig = Rig::new();
    let phone = rig.remote();
    phone.send(json!({"type":"start","req":"r","kind":"terminal","location":"ms"}));
    assert_eq!(phone.error(), "a remote client can't start a terminal");
    phone.quiet();
    assert_eq!(rig.spawned(), 0, "nothing started");
    rig.start(&phone);
    assert_eq!(rig.spawned(), 1);
}

#[test]
fn a_remote_client_may_watch_a_terminal_but_not_type_into_it() {
    let rig = Rig::new();
    let mac = rig.client();
    let phone = rig.remote();
    let (session, fake) = start_terminal(&rig, &mac, json!({}));
    phone.send(json!({"type":"attach","session":session}));
    phone.until(|line| matches!(line, Outbound::Attached { .. }));
    let keys = |data: &[u8]| json!({"type":"input","data":b64(data)});
    phone.send(json!({"type":"input","req":"k","session":session,"payload":keys(b"id\r")}));
    match phone.until(|line| matches!(line, Outbound::Error { .. })) {
        Outbound::Error { message, .. } => {
            assert_eq!(message, "a remote client can't type into a terminal");
        }
        _ => unreachable!(),
    }
    mac.send(json!({"type":"input","session":session,"payload":keys(b"s\r")}));
    wait_for("the Mac's keys", || !fake.received().is_empty());
    assert_eq!(fake.received(), [keys(b"s\r").to_string()], "the Mac's keys only");
}

#[test]
fn a_remote_client_is_a_watcher_like_any_other() {
    let rig = Rig::new();
    let (mac, phone) = (rig.client(), rig.remote());
    // it starts sessions, and hears every broadcast
    let (session, fake) = rig.start(&phone);
    assert!(matches!(mac.next(), Outbound::SessionStarted { .. }));
    mac.attach(&session);
    fake.says(prompt());
    assert_eq!(phone.event(), prompt());
    assert_eq!(mac.event(), prompt());
    phone.send(json!({"type":"input","session":session,"payload":{"type":"submit","text":"hi"}}));
    phone.quiet();
    assert_eq!(fake.received().len(), 1);
}

#[test]
fn the_prompts_cache_countdown_and_hellos_features_reach_every_front_end() {
    let rig = Rig::new();
    let (mac, phone) = (rig.client(), rig.remote());
    let (session, fake) = rig.start(&mac);
    phone.next();
    phone.attach(&session);
    let hello = json!({"type":"hello","protocol":2,"version":"1.93.0",
        "features":["replay-requests","live-entries","editor-context"]});
    let prompt = json!({"type":"prompt","percent":42,"provider":"claude-code",
        "conversation":"c","cache_expires_at":"2026-11-13T13:20:00Z"});
    fake.says(hello.clone());
    fake.says(prompt.clone());
    for watcher in [&mac, &phone] {
        assert_eq!(watcher.event(), hello);
        assert_eq!(watcher.event(), prompt);
    }

    // a phone that comes late: the hello as a last value, the gate after
    // its replay, both as MICA sent them
    let late = rig.remote();
    late.attach(&session);
    assert_eq!(late.event(), hello);
    late.quiet();
    assert_eq!(fake.received(), [r#"{"type":"replay","tag":"maha-1"}"#]);
    bracket(&fake, Some("maha-1"), "request");
    assert_eq!(
        types(&late, 3),
        ["history-begin", "history", "history-done"]
    );
    assert_eq!(late.event(), prompt);
}

#[test]
fn a_lines_editor_context_reaches_mica_as_sent_with_the_cap_applied_again() {
    let rig = Rig::new();
    let mac = rig.client();
    let (session, fake) = rig.start(&mac);
    let context = json!({"kind":"editor","path":"src/a.rs",
        "selection":{"from":{"line":1,"column":1},"to":{"line":2,"column":2}},
        "cursor":{"line":2,"column":2},"text":"ab\nc","truncated_lines":null,
        "also_open":["README.md"],"rev":null,"newer":"kept"});
    let line = json!({"type":"line","text":"this","editor_context":context});
    fake.says(prompt());
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":line}));
    assert!(matches!(mac.next(), Outbound::GateResolved { .. }));
    let sent: Value = serde_json::from_str(&fake.received()[0]).unwrap();
    assert_eq!(sent, line, "within the cap: untouched");

    // past the cap: the text left out, its lines counted
    let mut long = line.clone();
    long["editor_context"]["text"] = json!("x\n".repeat(3000));
    fake.says(prompt());
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":long}));
    assert!(matches!(mac.next(), Outbound::GateResolved { .. }));
    let sent: Value = serde_json::from_str(&fake.received()[1]).unwrap();
    assert_eq!(sent["text"], "this");
    assert_eq!(sent["editor_context"]["text"], Value::Null);
    assert_eq!(sent["editor_context"]["truncated_lines"], 3000);
    assert_eq!(sent["editor_context"]["path"], "src/a.rs");
    assert_eq!(sent["editor_context"]["also_open"], json!(["README.md"]));
}

#[test]
fn unshare_drops_every_remote_client_and_their_lone_sessions_end() {
    let rig = Rig::new();
    let (mac, phone) = (rig.client(), rig.remote());
    let (shared, _) = rig.start(&phone);
    mac.next();
    mac.attach(&shared);
    let (alone, fake_alone) = rig.start(&phone);
    mac.next();
    mac.send(json!({"type":"share","token":"t"}));
    mac.next();
    mac.send(json!({"type":"unshare"}));
    assert_eq!(mac.next(), Outbound::Unshared { req: None });
    // the session only the phone watched ends; the other carries on for the Mac
    assert_eq!(mac.next(), ending(&alone, EndReason::LastWatcherLeft));
    assert!(fake_alone.closed());
    mac.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = mac.next() else {
        panic!()
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session, shared);
    assert_eq!(sessions[0].watchers, 1);
    // the phone's lines stop: the hub let it go
    assert!(phone
        .0
        .output
        .recv_timeout(Duration::from_millis(100))
        .is_err());
}

#[test]
fn without_a_network_share_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let (hub, handle) = Hub::new(Settings::new(root.path()), Box::new(FakeSpawner::default()));
    let hub = thread::spawn(move || hub.run());
    let a = Watcher(handle.connect());
    a.next();
    a.send(json!({"type":"share","token":"t"}));
    assert_eq!(a.error(), "this harness can't share");
    handle.shutdown();
    hub.join().unwrap();
}

fn updated(session: &str, summary: Value) -> Outbound {
    Outbound::SessionUpdated {
        session: session.into(),
        summary,
    }
}

/// nothing more arrives, `session-updated`s included
fn silent(client: &Watcher) {
    client.send(json!({"type":"ping","req":"silent"}));
    assert_eq!(
        client.line(),
        Outbound::Pong {
            req: Some("silent".into())
        }
    );
}

#[test]
fn a_changed_summary_goes_to_every_client_at_most_once_an_interval() {
    // wide enough that a slow test thread under load still reads the next
    // changes within it
    let interval = Duration::from_secs(1);
    let rig = Rig::with(|settings| settings.summary_interval = interval);
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    assert!(matches!(b.line(), Outbound::SessionStarted { .. }));

    // the first change goes at once, to the watcher and to b alike; `first`
    // is taken before it, a true lower bound on the hub's send
    let first = Instant::now();
    fake.says(json!({"type":"title","activity":"question"}));
    assert!(matches!(a.line(), Outbound::Event { .. }));
    let waiting = updated(
        &session,
        json!({"state":"waiting","activity":"question","status":"has-question"}),
    );
    assert_eq!(a.line(), waiting);
    assert_eq!(b.line(), waiting);

    // the next ones within the interval wait, and only the latest goes
    fake.says(json!({"type":"title","activity":"working"}));
    fake.says(json!({"type":"title","activity":"idle"}));
    assert!(matches!(a.line(), Outbound::Event { .. }));
    assert!(matches!(a.line(), Outbound::Event { .. }));
    silent(&b);
    let idle = updated(
        &session,
        json!({"state":"idle","activity":"idle","status":"idle"}),
    );
    assert_eq!(b.line(), idle);
    assert!(first.elapsed() >= interval);
    assert_eq!(a.line(), idle);

    // a line that changes nothing in it sends none, then or later
    fake.says(json!({"type":"title","activity":"idle"}));
    assert!(matches!(a.line(), Outbound::Event { .. }));
    thread::sleep(interval + Duration::from_millis(50));
    silent(&a);
    silent(&b);
}

#[test]
fn a_change_back_within_the_interval_sends_nothing() {
    let interval = Duration::from_millis(200);
    let rig = Rig::with(|settings| settings.summary_interval = interval);
    let a = rig.client();
    let (session, fake) = rig.start(&a);
    fake.says(json!({"type":"title","activity":"idle"}));
    a.event();
    assert_eq!(
        a.line(),
        updated(
            &session,
            json!({"state":"idle","activity":"idle","status":"idle"})
        )
    );
    fake.says(json!({"type":"title","activity":"approval"}));
    fake.says(json!({"type":"title","activity":"idle"}));
    a.event();
    a.event();
    thread::sleep(interval + Duration::from_millis(50));
    silent(&a);
}

#[test]
fn a_gate_opening_and_answered_updates_the_summary_while_mica_works() {
    let rig = Rig::with(|settings| settings.summary_interval = Duration::ZERO);
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    assert!(matches!(b.line(), Outbound::SessionStarted { .. }));
    fake.says(json!({"type":"title","activity":"working"}));
    assert!(matches!(a.line(), Outbound::Event { .. }));
    let working = updated(
        &session,
        json!({"state":"working","activity":"working","status":"waiting-on-ai"}),
    );
    assert_eq!(a.line(), working);
    assert_eq!(b.line(), working);

    for (gate, request, state, answer) in [
        (
            "approve",
            json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}),
            "approval",
            json!({"type":"decision","answer":"y"}),
        ),
        (
            "reply",
            json!({"type":"reply","request":"which?"}),
            "waiting",
            json!({"type":"answer","text":"main"}),
        ),
    ] {
        // the hand appears for every client, watcher or not
        fake.says(request);
        let Outbound::Event { payload, .. } = a.line() else {
            panic!("not the gate's event")
        };
        let status = if gate == "approve" {
            "needs-approval"
        } else {
            "has-question"
        };
        let mut summary =
            json!({"state":state,"activity":"working","gate":gate,"status":status});
        if gate == "approve" {
            // an open approval is named, by the ask id its event carries
            summary["pending"] = json!({
                "command": "run-shell-unsandboxed: ls",
                "ask": payload["ask"],
            });
        }
        let raised = updated(&session, summary);
        assert_eq!(a.line(), raised);
        assert_eq!(b.line(), raised);
        // and goes once it is answered
        a.send(json!({"type":"input","session":session,"payload":answer}));
        assert!(matches!(a.line(), Outbound::GateResolved { .. }));
        assert_eq!(a.line(), working);
        assert_eq!(b.line(), working);
    }
}

#[test]
fn the_list_and_session_started_carry_the_summary() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, _fake) = start_terminal(&rig, &a, Value::Null);
    let Outbound::SessionStarted { summary, .. } = b.line() else {
        panic!("not session-started")
    };
    let in_control =
        json!({"rows":24,"cols":80,"controller":a.0.id(),"paused":false,"running":false});
    assert_eq!(summary.as_deref(), Some(&in_control));
    b.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = b.line() else {
        panic!("not sessions")
    };
    assert_eq!(sessions[0].summary, Some(in_control));

    // the controller leaving changes it: everyone is told
    b.attach(&session);
    a.send(json!({"type":"detach","session":session}));
    assert_eq!(
        b.next_updated(),
        updated(
            &session,
            json!({"rows":24,"cols":80,"controller":b.0.id(),"paused":false,"running":false})
        )
    );
}

#[test]
fn microspaces_lists_every_microspace_under_the_root() {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.root.path().join("deep/inner/.microspace")).unwrap();
    std::fs::create_dir_all(rig.root.path().join(".hidden/.microspace")).unwrap();
    let client = rig.client();
    client.send(json!({"type":"microspaces","req":"m"}));
    assert_eq!(
        client.next(),
        Outbound::Microspaces {
            req: Some("m".into()),
            items: vec![
                macroharness_wire::wire::MicrospaceInfo {
                    location: "deep/inner".into(),
                    name: "inner".into(),
                    ..Default::default()
                },
                macroharness_wire::wire::MicrospaceInfo {
                    location: "ms".into(),
                    name: "ms".into(),
                    ..Default::default()
                },
            ]
        }
    );
}

#[test]
fn every_client_is_told_when_the_macrospaces_microspaces_change() {
    let rig = Rig::with(|settings| settings.relist = Duration::from_millis(50));
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"microspaces"}));
    let Outbound::Microspaces { items, .. } = a.next() else {
        panic!("not microspaces")
    };
    assert_eq!(items.len(), 1);

    // a new microspace on disk: the next timed listing tells everyone
    std::fs::create_dir_all(rig.root.path().join("new/.microspace")).unwrap();
    let changed = |watcher: &Watcher| match watcher.next() {
        Outbound::MicrospacesChanged { items } => items
            .into_iter()
            .map(|item| item.location)
            .collect::<Vec<_>>(),
        other => panic!("not microspaces-changed: {other:?}"),
    };
    assert_eq!(changed(&a), ["ms", "new"]);
    assert_eq!(changed(&b), ["ms", "new"]);

    // unchanged: nothing more
    thread::sleep(Duration::from_millis(150));
    a.quiet();
    b.quiet();

    // a `microspaces` that finds a change tells everyone too
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"microspaces"}));
    assert!(matches!(a.next(), Outbound::Microspaces { .. }));
    std::fs::remove_dir_all(rig.root.path().join("ms")).unwrap();
    a.send(json!({"type":"microspaces","req":"again"}));
    assert_eq!(
        a.next(),
        Outbound::Microspaces {
            req: Some("again".into()),
            items: vec![]
        }
    );
    let gone = Outbound::MicrospacesChanged { items: vec![] };
    assert_eq!(a.next(), gone);
    assert_eq!(b.next(), gone);
}

/// 063938: the hub's loop takes its `now` before a timed listing's walk;
/// a walk that took 9 s (under load) must still leave a whole `relist`
/// after it ends before the next, never 1 s
#[test]
fn the_next_timed_listing_is_due_a_relist_after_the_walk_ends() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
    let relist = Duration::from_secs(10);
    let mut settings = Settings::new(root.path());
    settings.user_config = root.path().join("no-user-config");
    settings.state_dir = root.path().join("ms/.microspace/test-state");
    settings.toolbox = "fake-toolbox".into();
    settings.mail_prompts = false;
    settings.relist = relist;
    settings.follow = Duration::ZERO;
    settings.nav_follow = false;
    settings.shells = false;
    settings.thermal = false;
    settings.scratch = root.path().join("scratch");
    let (hub, handle) = Hub::new(settings, Box::new(FakeSpawner::default()));
    let mut hub = hub
        .with_recipients(Box::new(FakeRecipients::default()))
        .with_fencing_probe(Box::new(fencing::FakeProbe::default()))
        .with_reminder_command(Box::new(super::schedules::FakeReminders::default()));
    // a client to tell: timed listings run only while there is one
    let _client = handle.connect();
    let connected = hub.rx.try_recv().expect("the client's connect");
    hub.handle(connected);

    // the loop's `now`, 9 s before the walk it starts ends
    let before = Instant::now()
        .checked_sub(Duration::from_secs(9))
        .expect("an uptime past 9 s");
    hub.listing.next = Some(before);
    // the walk ends after this (and before `reap` returns, which does more)
    let called = Instant::now();
    hub.reap(before);

    let next = hub.listing.next.expect("the next timed listing");
    assert!(
        next >= called + relist,
        "the next listing is due {:?} after the walk began, not a whole relist",
        next.saturating_duration_since(called)
    );
}

/// the conversation at `dir` held as a MICA holds it: its lock, until dropped
fn hold(dir: &Path) -> microharness_convos::Lock {
    match microharness_convos::Lock::acquire(dir).unwrap() {
        microharness_convos::Acquired::Held(lock) => lock,
        microharness_convos::Acquired::Busy => panic!("already held"),
    }
}

mod account;
mod agent_lines;
mod anonymous;
mod archive;
mod attaching;
mod audit;
mod auto_archive;
mod browse;
mod command;
mod delete;
mod due;
mod editor;
mod emergency;
mod ends;
mod fenced;
mod file_agents;
mod files;
mod following;
mod idle;
mod idle_end;
mod keepawake;
mod levels;
mod lifetime;
mod lift_stop;
mod mail;
mod mail_reads;
mod make;
mod mcp_tokens;
mod moving;
mod nav;
mod outlive;
mod pacing;
mod pacing_accounts;
mod pacing_switch;
mod pause;
mod place;
mod processes;
mod pushes;
mod queue_start;
mod cold;
mod rename;
mod repairing;
mod restart;
mod resume;
mod run_notes;
mod schedules;
mod scratch;
mod scratch_agents;
mod scratch_notes;
mod session_log;
mod shell_link;
mod shells;
mod priority;
mod slow;
mod red_alert;
mod star;
mod starting;
mod starts;
mod stop_pending;
mod stopper_note;
mod stopping;
mod surfacing;
mod sweep;
mod switching;
mod ticks;
mod viewer;
