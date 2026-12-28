//! Reminders (the suite's design `2026-12-03-sidebar-rows-and-names-design.md`, "The wire
//! (mitp)"; microprotocol's `docs/scheduled-prompts.md`, "Reminders"): each agent keeps its own in
//! `reminders.json` in its package, which only the toolbox writes; the hub reads them, fires them,
//! lists them, and cancels one for a client through the toolbox.
//!
//! - **Read:** every package of a microspace, whenever the hub lists it (the microspaces' listing,
//!   a client's `conversations` or `rescan`), so an agent restored, moved in or relinked is read at
//!   the next scan; and on an agent's `reminders-changed` (MICA sends it after the toolbox changed
//!   the file); a stamp with copies is read from the package a copy is not (else the held one),
//!   with a warning, once, in the log and the audit trail when a copy holds reminders too
//! - **The toolbox:** `fx-microtoolbox reminders`, run on the hub thread, is given
//!   [`TOOLBOX_TIMEOUT`] to answer, then killed
//! - **The old store:** a microspace's `.microspace/schedules.json` is moved into its agents'
//!   packages on first read (`fx-microtoolbox reminders import`), then renamed
//!   `schedules.json.migrated`; an entry whose agent has no package is dropped, and audited; an
//!   import that fails leaves the old store as it is, to be tried again at the next start; a
//!   temporary `.import` file a stopped harness left is removed
//! - **The clock:** the pacer's (`pacing.clock`, epoch seconds), so a Mac asleep through a due time
//!   is noticed within a minute of waking (the loop's wait is capped at [`TICK`])
//! - **Firing:** a reminder fires once its `next_due` has come; its run is queued on the agent's
//!   session (`Source::Schedule`), the agent started for it if need be, and audited `reminder`
//!   `fired`; it is `queued` in the listing until the agent's file moves its `next_due` (MICA runs
//!   `reminders ran` as the run's turn starts), so it fires once per due time
//! - **A lost run fires again** (005252): a restart carries the runs waiting to the new session;
//!   a session that ends with runs waiting (a stop, a crash) leaves them to fire again at the next
//!   tick; and, as a safety net, a fired run no session holds whose `next_due` hasn't moved fires
//!   again [`lost_after`] it went to its agent (or fired, if it never went)
//! - **Never from a stale list** (143437): the files are read again before a due reminder fires,
//!   so one cancelled there never fires; a call whose run ended with its `next_due` unmoved is
//!   not started again for an interval (at least [`RETRY_SECS`]), and says so in the log and the
//!   audit trail (054520: the run, how it ended, the `next_due` it left);
//!   (050654: the harness first marks such a run ran itself; if the due time still doesn't
//!   move, the fifth run in a row turns the reminder off and tells its agent once; a run that
//!   needs a session is neither marked, counted nor held: `lost_after` still stops a refire);
//!   that hold lives in memory, so after a restart a stuck reminder may fire once more before it
//!   is held again
//! - **No agent:** a run that finds no agent (the cap, a failed start) is tried again a [`TICK`]
//!   later
//! - **A call reminder** (the suite's design `2026-12-08-100857-reminder-runs-script-design.md`,
//!   "Firing (maha)"): one with a `call` starts a short-lived `reminder-run` instead of queuing a
//!   line (`hub::reminder_runs`), never for a stopped or held agent; it isn't due again while the
//!   run goes (`running` in the listing); a quiet result does nothing more, a waking one queues
//!   `call_text` on its agent (started if need be), one that needs a session fires as a plain
//!   reminder does, and a run that died without one is recorded exit `-1`, marked ran if its file
//!   hasn't moved it on, and wakes its agent with what it left
//! - **The old frames:** a MICA's `prompt-schedule` and `prompt-cancel` are refused

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use macroharness_prompts::idle::Source;
use macroharness_prompts::schedules as store;
use macroharness_spaces::{agents, conversations};
use macroharness_wire::wire::{EndReason, Outbound};
use microprotocol::scheduled_prompt::{
    call_text, parse_interval, parse_time, PromptRefusal, ReminderRun, ScheduledPrompt,
};
use microprotocol::ui_events::Request as AgentRequest;
use microprotocol_util::audit::{
    Who, EVENT_FIRED, EVENT_REMINDER_SKIPPED, FIELD_HOST_SUSPENDED, FIELD_LATE_SECS, KIND_REMINDER,
    WHY_INACTIVE,
};
use serde_json::json;
use serde_json::Value;

use super::auditing::fields;
use super::fencing::drain;
use super::reminder_runs::{default_runner, ReminderRunner, RunEnded, KILL_GRACE};
use super::starting::microspace_of;
use super::HubMsg;
use super::{resuming, Hub, Session, SessionId};

/// the longest the loop waits between looks at the wall clock
const TICK: Duration = Duration::from_secs(60);

/// the lines of a call whose run left its `next_due` unmoved, for the tests
#[cfg(test)]
pub(super) static UNMOVED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// how long a run that found no agent waits to be tried again, in seconds
const RETRY_SECS: i64 = 60;

/// how many runs in a row may end with the same `next_due` unmoved before the reminder is
/// turned off (050654)
const UNMOVED_LIMIT: u32 = 5;

/// the least time a fired run no session holds waits before it counts as lost, in seconds
const LOST_MIN_SECS: i64 = 600;

/// how long the toolbox has to answer a `reminders` or `shells` command
pub(super) const TOOLBOX_TIMEOUT: Duration = Duration::from_secs(10);

/// how long a finished toolbox's output is waited for (a child of its may hold the pipe)
const PIPE_WAIT: Duration = Duration::from_millis(500);

/// what a refused `prompt-schedule` or `prompt-cancel` says
const REPLACED: &str = "reminders replaced scheduled prompts: use reminder-set";

/// a fired reminder: its microspace, its agent's stamp, its id and the `next_due` it fired at
type Fired = (String, String, String, String);

/// runs one of the toolbox's commands (`reminders`, or the shells migration's `shells`)
pub trait ToolboxRun: Send {
    /// `<toolbox> <command> <args>`: what it printed, or why it failed
    fn run(&mut self, toolbox: &str, args: &[String]) -> Result<String, String>;
}

/// a harness's command: runs the toolbox, and waits for it no longer than its timeout (it runs
/// on the hub thread, which every session of the window waits on)
pub(super) struct ToolboxCommand {
    /// the toolbox's command: `reminders` or `shells`
    command: &'static str,
    timeout: Duration,
}

impl ToolboxCommand {
    /// the toolbox's `command`, giving it `timeout` to answer, then killing it
    pub(super) fn running(command: &'static str, timeout: Duration) -> Self {
        Self { command, timeout }
    }
}

/// what a pipe gave, as text
fn text_of(pipe: &Receiver<Vec<u8>>) -> String {
    let bytes = pipe.recv_timeout(PIPE_WAIT).unwrap_or_default();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

impl ToolboxRun for ToolboxCommand {
    fn run(&mut self, toolbox: &str, args: &[String]) -> Result<String, String> {
        let mut child = Command::new(toolbox)
            .arg(self.command)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("{toolbox}: {err}"))?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{toolbox} {} gave no answer within {:?}",
                        self.command, self.timeout
                    ));
                }
                Err(err) => return Err(format!("{toolbox}: {err}")),
            }
        };
        if status.success() {
            return Ok(text_of(&stdout));
        }
        let why = text_of(&stderr);
        Err(if why.is_empty() {
            format!("{toolbox} {}: {status}", self.command)
        } else {
            why
        })
    }
}

/// the command of a unit test that names none: no toolbox is ever run
struct NoCommand;

impl ToolboxRun for NoCommand {
    fn run(&mut self, _toolbox: &str, _args: &[String]) -> Result<String, String> {
        Err("no toolbox in unit tests".into())
    }
}

/// a harness's toolbox `command`; in unit tests one that never runs a toolbox
pub(super) fn default_command(command: &'static str) -> Box<dyn ToolboxRun> {
    if cfg!(test) {
        Box::new(NoCommand)
    } else {
        Box::new(ToolboxCommand::running(command, TOOLBOX_TIMEOUT))
    }
}

/// a toolbox's `reminders` as a test sees it: each call's arguments (and, for `import`, its
/// file's text then), recorded; `cancel` takes the id out of the package's file, as the toolbox
/// would; every call fails once the test says
#[cfg(test)]
#[derive(Clone, Default)]
pub struct FakeReminders(pub std::sync::Arc<std::sync::Mutex<FakeState>>);

#[cfg(test)]
#[derive(Default)]
pub struct FakeState {
    /// each call: its arguments, and an imported file's text
    pub calls: Vec<(Vec<String>, Option<String>)>,
    /// every call fails, with this
    pub fail: Option<String>,
    /// `ran` moves the reminder's `next_due` on, as the toolbox does (else it changes nothing)
    pub ran_moves: bool,
}

#[cfg(test)]
impl FakeReminders {
    /// the calls so far
    pub fn calls(&self) -> Vec<(Vec<String>, Option<String>)> {
        self.0.lock().unwrap().calls.clone()
    }

    /// `ran` moves a reminder's `next_due` on from now
    pub fn ran_moves(&self) {
        self.0.lock().unwrap().ran_moves = true;
    }

    /// every call fails from now, with `why` (`None`: they go again)
    pub fn fail(&self, why: Option<&str>) {
        self.0.lock().unwrap().fail = why.map(str::to_owned);
    }
}

#[cfg(test)]
impl ToolboxRun for FakeReminders {
    fn run(&mut self, _toolbox: &str, args: &[String]) -> Result<String, String> {
        let after = |flag: &str| {
            let at = args.iter().position(|arg| arg == flag)?;
            args.get(at + 1).cloned()
        };
        let mut state = self.0.lock().unwrap();
        let file = after("--file").and_then(|file| std::fs::read_to_string(file).ok());
        state.calls.push((args.to_vec(), file));
        if let Some(why) = &state.fail {
            return Err(why.clone());
        }
        if args.first().map(String::as_str) == Some("cancel") {
            let (Some(package), Some(id)) = (after("--package"), after("--id")) else {
                return Err("cancel needs --package and --id".into());
            };
            let path = Path::new(&package).join(store::FILE);
            let text = std::fs::read_to_string(&path).map_err(|err| err.to_string())?;
            let mut file: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
            if let Some(list) = file.get_mut("reminders").and_then(Value::as_array_mut) {
                list.retain(|reminder| reminder.get("id").and_then(Value::as_str) != Some(id.as_str()));
            }
            std::fs::write(&path, file.to_string()).map_err(|err| err.to_string())?;
            return Ok(format!("cancelled {id}"));
        }
        if state.ran_moves && args.first().map(String::as_str) == Some("ran") {
            let (Some(package), Some(id)) = (after("--package"), after("--id")) else {
                return Err("ran needs --package and --id".into());
            };
            let path = Path::new(&package).join(store::FILE);
            let text = std::fs::read_to_string(&path).map_err(|err| err.to_string())?;
            let mut file: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
            if let Some(list) = file.get_mut("reminders").and_then(Value::as_array_mut) {
                for reminder in list.iter_mut() {
                    if reminder.get("id").and_then(Value::as_str) == Some(id.as_str()) {
                        reminder["next_due"] = json!("2099-01-01T00:00:00+00:00");
                    }
                }
            }
            std::fs::write(&path, file.to_string()).map_err(|err| err.to_string())?;
            return Ok(format!("ran {id}"));
        }
        if matches!(args.first().map(String::as_str), Some("skip" | "enable")) {
            let (Some(package), Some(id)) = (after("--package"), after("--id")) else {
                return Err("needs --package and --id".into());
            };
            let path = Path::new(&package).join(store::FILE);
            let text = std::fs::read_to_string(&path).map_err(|err| err.to_string())?;
            let mut file: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
            let verb = args[0].clone();
            let on = args.iter().any(|arg| arg == "--on");
            if let Some(list) = file.get_mut("reminders").and_then(Value::as_array_mut) {
                if verb == "skip" {
                    list.retain(|r| {
                        let mine = r.get("id").and_then(Value::as_str) == Some(id.as_str());
                        !(mine && r["schedule"].get("at").is_some())
                    });
                }
                for reminder in list.iter_mut() {
                    if reminder.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                        continue;
                    }
                    if verb == "skip" {
                        reminder["next_due"] = json!("2099-01-01T00:00:00+00:00");
                    } else if on {
                        reminder.as_object_mut().expect("a reminder").remove("enabled");
                        reminder["next_due"] = json!("2099-01-01T00:00:00+00:00");
                    } else {
                        reminder["enabled"] = json!(false);
                    }
                }
            }
            std::fs::write(&path, file.to_string()).map_err(|err| err.to_string())?;
            return Ok(format!("{verb} {id}"));
        }
        Ok("done".into())
    }
}

/// the reminders this harness holds
pub(super) struct Schedules {
    /// each microspace's reminders (by location), as its agents' files hold them
    held: BTreeMap<String, Vec<ScheduledPrompt>>,
    /// the microspaces read
    loaded: BTreeSet<String>,
    /// the reminders fired whose agent's file hasn't moved them on yet, and when each fired or
    /// its run went to its agent
    fired: BTreeMap<Fired, i64>,
    /// the reminders due that found no agent, and when they are tried again
    retry: BTreeMap<Fired, i64>,
    /// the agents whose copies were warned of, by microspace and stamp
    warned: BTreeSet<(String, String)>,
    /// the agents whose file couldn't be read, warned of once until it reads cleanly, by
    /// microspace and stamp
    unreadable: BTreeSet<(String, String)>,
    /// runs the toolbox's `reminders`
    command: Box<dyn ToolboxRun>,
    /// the call reminders whose short-lived run goes (`hub::reminder_runs`), by microspace,
    /// stamp and id, each as it was when its run started: not due again until it ends
    running: BTreeMap<(String, String, String), ScheduledPrompt>,
    /// starts their runs
    pub(super) runner: Box<dyn ReminderRunner>,
    /// the reminders due while their agent was inactive whose skip the toolbox refused, by
    /// microspace, stamp and id, each with the `next_due` it was held at: neither fired nor
    /// tried again until a read finds its `next_due` moved
    skip_failed: BTreeMap<(String, String, String), String>,
    /// the call reminders whose runs ended with their `next_due` unmoved, by microspace, stamp
    /// and id: that `next_due` and how many runs in a row left it (050654)
    unmoved: BTreeMap<(String, String, String), (String, u32)>,
    /// the last pass of the timer: the wall clock (epoch seconds) and the awake clock then, so a
    /// sleep of the Mac shows as the one running on past the other (`hub::keepawake`)
    pass: Option<(i64, std::time::Instant)>,
    /// whether the current pass found a suspend: the `fired` entries of that pass say so
    suspended: bool,
}

impl Default for Schedules {
    fn default() -> Self {
        Self {
            held: BTreeMap::new(),
            loaded: BTreeSet::new(),
            fired: BTreeMap::new(),
            retry: BTreeMap::new(),
            warned: BTreeSet::new(),
            unreadable: BTreeSet::new(),
            command: default_command("reminders"),
            running: BTreeMap::new(),
            runner: default_runner(),
            skip_failed: BTreeMap::new(),
            unmoved: BTreeMap::new(),
            pass: None,
            suspended: false,
        }
    }
}

impl Schedules {
    /// with this command for the toolbox's `reminders`
    #[cfg(test)]
    pub(super) fn with_command(mut self, command: Box<dyn ToolboxRun>) -> Self {
        self.command = command;
        self
    }

    /// with this runner for the call reminders' `reminder-run`
    #[cfg(test)]
    pub(super) fn with_runner(mut self, runner: Box<dyn ReminderRunner>) -> Self {
        self.runner = runner;
        self
    }
}

/// a reminder's key while its run goes: its microspace, stamp and id
fn running_key(location: &str, prompt: &ScheduledPrompt) -> (String, String, String) {
    (location.to_owned(), prompt.stamp.clone(), prompt.id.clone())
}

/// how a call reminder's run went at its start
enum Called {
    /// it goes
    Started,
    /// its agent has no package (or its microspace went): tried again a minute on
    NoPackage,
    /// it couldn't start, and why
    Failed(String),
}

/// the result a run printed: its last line that isn't empty, as microprotocol's `ReminderRun`;
/// none from a run killed at its limit, or one that printed none
fn result_of(ended: &RunEnded) -> Option<ReminderRun> {
    if ended.killed {
        return None;
    }
    let line = ended.stdout.lines().rev().find(|line| !line.trim().is_empty())?;
    serde_json::from_str(line.trim()).ok()
}

/// what a run that died without a result left, as its agent is woken with it: exit `-1`, what it
/// printed, and how it ended
fn died_run(ended: &RunEnded) -> ReminderRun {
    let how = match (ended.killed, ended.code) {
        (true, _) => "the reminder's run was killed at its limit, with no result".to_owned(),
        (false, Some(code)) => format!("the reminder's run exited {code} with no result"),
        (false, None) => "the reminder's run was ended by a signal, with no result".to_owned(),
    };
    let said = ended.stderr.trim_end();
    ReminderRun {
        exit: -1,
        stdout: ended.stdout.trim_end().to_owned(),
        stderr: if said.is_empty() { how } else { format!("{said}\n{how}") },
        timed_out: ended.killed,
        ..ReminderRun::default()
    }
}

/// a reminder's key as fired
fn fired_key(location: &str, prompt: &ScheduledPrompt) -> Fired {
    (
        location.to_owned(),
        prompt.stamp.clone(),
        prompt.id.clone(),
        prompt.next_due.clone(),
    )
}

/// how long after it went to its agent (or fired) a run no session holds counts as lost, so
/// fires again: twice its interval, and never under [`LOST_MIN_SECS`] (a run already sent, its
/// turn not yet started, is not fired twice)
fn lost_after(prompt: &ScheduledPrompt) -> i64 {
    prompt
        .schedule
        .every
        .as_deref()
        .and_then(parse_interval)
        .and_then(|every| i64::try_from(every).ok())
        .map_or(LOST_MIN_SECS, |every| every.saturating_mul(2).max(LOST_MIN_SECS))
}

/// removes the temporary import files a harness stopped mid-migration left in `config`
fn sweep_imports(config: &Path) {
    let Ok(entries) = std::fs::read_dir(config) else {
        return;
    };
    let prefix = format!("{}.", store::OLD_FILE);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".import") {
            if let Err(err) = std::fs::remove_file(entry.path()) {
                tracing::warn!("can't remove {name}: {err}");
            }
        }
    }
}

impl Hub {
    /// at start: every microspace's reminders are read
    pub(super) fn schedules_start(&mut self) {
        let locations: Vec<String> = self
            .microspaces()
            .into_iter()
            .map(|item| item.location)
            .collect();
        self.schedules_load(locations.iter().map(String::as_str));
    }

    /// the reminders of microspaces, read as the hub lists them: one read before, again (listed
    /// to every client when they changed); one not read yet, its old store migrated first (an
    /// anonymous harness keeps none: its agents' MICAs are told of no `reminders`)
    pub(super) fn schedules_load<'a>(&mut self, locations: impl IntoIterator<Item = &'a str>) {
        if self.settings.anonymous {
            return;
        }
        for location in locations {
            if self.schedules.loaded.contains(location) {
                self.schedules_reread(location);
                continue;
            }
            let Some((dir, _)) = self.microspace_dirs(location) else {
                continue;
            };
            self.schedules.loaded.insert(location.to_owned());
            self.schedules_migrate(location, &dir);
            self.schedules_read(location);
            if !self.schedules_in(location).is_empty() {
                self.schedules_broadcast(location);
            }
        }
    }

    /// a microspace's reminders read again: listed to every client when they changed
    fn schedules_reread(&mut self, location: &str) {
        if self.schedules_read(location) {
            self.schedules_changed(location);
        }
    }

    /// read every package's reminders in a microspace; whether its list changed. The fired
    /// reminders the files have moved on (or dropped) are forgotten, and any run of theirs still
    /// queued is withdrawn
    fn schedules_read(&mut self, location: &str) -> bool {
        let Some((dir, convos)) = self.microspace_dirs(location) else {
            return false;
        };
        let code = self.code_of(location);
        let entries = conversations::list_in(&convos);
        let mut stamps: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.package.as_deref().is_some_and(|p| !p.is_empty()))
            .map(|entry| entry.stamp.as_str())
            .collect();
        stamps.sort_unstable();
        stamps.dedup();
        let mut prompts = Vec::new();
        let mut warnings = Vec::new();
        for stamp in stamps {
            let packages: Vec<_> = entries
                .iter()
                .filter(|entry| entry.stamp == stamp)
                .filter(|entry| entry.package.as_deref().is_some_and(|p| !p.is_empty()))
                .collect();
            let pick = packages
                .iter()
                .find(|entry| !entry.copy)
                .or_else(|| packages.iter().find(|entry| entry.held))
                .unwrap_or(&packages[0]);
            let package = dir.join(pick.package.as_deref().unwrap_or_default());
            let (reminders, bad) = store::read(&package);
            let key = (location.to_owned(), stamp.to_owned());
            // said once, not at every scan, until the file reads cleanly
            match bad {
                Some(why) => {
                    if self.schedules.unreadable.insert(key) {
                        warnings.push(format!("an agent's reminders can't be read: {why}"));
                    }
                }
                None => {
                    self.schedules.unreadable.remove(&key);
                }
            }
            let copied = packages.iter().any(|entry| {
                !std::ptr::eq(*entry, *pick)
                    && dir
                        .join(entry.package.as_deref().unwrap_or_default())
                        .join(store::FILE)
                        .exists()
            });
            let key = (location.to_owned(), stamp.to_owned());
            if copied && self.schedules.warned.insert(key) {
                warnings.push(format!(
                    "agent {stamp} in {location} has copies: its reminders are read from {}, its copies' are not",
                    pick.package.as_deref().unwrap_or_default()
                ));
            }
            let name = conversations::display_name(pick);
            let address = agents::address_in(&convos, &code, stamp);
            for reminder in &reminders {
                let fired = (
                    location.to_owned(),
                    stamp.to_owned(),
                    reminder.id.clone(),
                    reminder.next_due.clone(),
                );
                let queued = self.schedules.fired.contains_key(&fired);
                let running = self
                    .schedules
                    .running
                    .contains_key(&(location.to_owned(), stamp.to_owned(), reminder.id.clone()));
                prompts.push(store::listing(
                    reminder,
                    stamp,
                    &name,
                    address.as_deref(),
                    (queued, running),
                ));
            }
        }
        for warning in warnings {
            tracing::warn!("{warning}");
            self.audit_chore("reminders", false, &warning);
        }
        let current: BTreeSet<Fired> = prompts.iter().map(|p| fired_key(location, p)).collect();
        let gone: Vec<Fired> = self
            .schedules
            .fired
            .keys()
            .filter(|key| key.0 == location && !current.contains(*key))
            .cloned()
            .collect();
        for key in &gone {
            self.schedules.fired.remove(key);
        }
        self.schedules
            .retry
            .retain(|key, _| key.0 != location || current.contains(key));
        // a fired run whose reminder moved on or went: off its agent's queue, if it is still there
        let live: BTreeSet<(String, String)> = prompts
            .iter()
            .map(|p| (p.stamp.clone(), p.id.clone()))
            .collect();
        let mut withdrawn: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (_, stamp, id, _) in gone {
            if !live.contains(&(stamp.clone(), id.clone())) {
                withdrawn.entry(stamp).or_default().insert(id);
            }
        }
        for (stamp, ids) in withdrawn {
            self.schedules_withdraw(location, &stamp, &ids);
        }
        let before = self.schedules.held.get(location).cloned().unwrap_or_default();
        let changed = before != prompts;
        if prompts.is_empty() {
            self.schedules.held.remove(location);
        } else {
            self.schedules.held.insert(location.to_owned(), prompts);
        }
        changed
    }

    /// the old store moved into the agents' packages, once: each agent's entries through the
    /// toolbox's `reminders import`; the store is renamed when every import went (an import
    /// skips the ids it holds, so one tried again is harmless)
    fn schedules_migrate(&mut self, location: &str, dir: &Path) {
        let config = dir.join(".microspace");
        sweep_imports(&config);
        let by_stamp = match store::read_old(&config) {
            Ok(Some(by_stamp)) => by_stamp,
            Ok(None) => return,
            Err(why) => {
                let detail = format!("the old scheduled prompts can't be read: {why}");
                tracing::warn!("{detail}");
                self.audit_chore("reminders-migration", false, &detail);
                return;
            }
        };
        let toolbox = self.settings.toolbox.clone();
        let mut all_went = true;
        for (stamp, entries) in by_stamp {
            let Some(package) = conversations::package_of(dir, &stamp) else {
                let detail = format!(
                    "the old scheduled prompts of agent {stamp} in {location} were dropped: it has no package"
                );
                tracing::warn!("{detail}");
                self.audit_chore("reminders-migration", false, &detail);
                continue;
            };
            let file = config.join(format!("{}.{stamp}.import", store::OLD_FILE));
            let text = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into());
            if let Err(err) = std::fs::write(&file, text) {
                let detail = format!("{}: {err}", file.display());
                tracing::warn!("reminders: {detail}");
                self.audit_chore("reminders-migration", false, &detail);
                all_went = false;
                continue;
            }
            let args = vec![
                "import".to_owned(),
                "--package".to_owned(),
                dir.join(&package).display().to_string(),
                "--file".to_owned(),
                file.display().to_string(),
            ];
            let ran = self.schedules.command.run(&toolbox, &args);
            let _ = std::fs::remove_file(&file);
            match ran {
                Ok(said) => {
                    let detail = format!("agent {stamp} in {location}: {said}");
                    self.audit_chore("reminders-migration", true, &detail);
                }
                Err(why) => {
                    let detail = format!("agent {stamp} in {location}: {why}");
                    tracing::warn!("reminders import: {detail}");
                    self.audit_chore("reminders-migration", false, &detail);
                    all_went = false;
                }
            }
        }
        if all_went {
            if let Err(err) = std::fs::rename(config.join(store::OLD_FILE), config.join(store::MIGRATED)) {
                tracing::warn!("can't rename the old scheduled prompts: {err}");
            }
        }
    }

    /// the listings a client gets when it attaches: one per microspace that holds any
    pub(super) fn schedules_replay(&self) -> Vec<Outbound> {
        self.schedules
            .held
            .iter()
            .filter(|(_, prompts)| !prompts.is_empty())
            .map(|(location, prompts)| Outbound::ScheduledPrompts {
                microspace: location.clone(),
                prompts: prompts.clone(),
            })
            .collect()
    }

    /// a microspace's reminders, as held (none: an empty list)
    pub(super) fn schedules_in(&self, location: &str) -> &[ScheduledPrompt] {
        self.schedules.held.get(location).map_or(&[], Vec::as_slice)
    }

    /// whether an agent holds reminders: it isn't archived for being idle
    pub(super) fn reminders_pending(&self, location: &str, stamp: &str) -> bool {
        self.schedules_in(location).iter().any(|p| p.stamp == stamp)
    }

    /// a microspace's reminders changed: listed to every client (an empty list clears its row)
    fn schedules_changed(&mut self, location: &str) {
        self.schedules_broadcast(location);
        // an agent's row shows its reminders
        self.nav_follow();
    }

    fn schedules_broadcast(&self, location: &str) {
        let prompts = self.schedules.held.get(location).cloned().unwrap_or_default();
        self.clients.send_all(&Outbound::ScheduledPrompts {
            microspace: location.to_owned(),
            prompts,
        });
    }

    // ---- the agent's frames and the client's ------------------------------------------------

    /// a MICA's `reminders-changed`: its microspace read again; its `prompt-schedule` or
    /// `prompt-cancel`: refused, since reminders replaced them
    pub(super) fn schedules_take(&mut self, session: &str, payload: &Value) -> bool {
        match payload.get("type").and_then(Value::as_str) {
            Some("reminders-changed") => {
                let location = match self.sessions.get(session) {
                    Some(live) => microspace_of(live),
                    None => return true,
                };
                self.schedules_load([location.as_str()]);
                true
            }
            Some("prompt-schedule" | "prompt-cancel") => {
                if let Some(req) = payload.get("req").and_then(Value::as_str) {
                    let refused = AgentRequest::PromptRefused {
                        req: req.to_owned(),
                        reason: PromptRefusal::Other,
                        detail: REPLACED.to_owned(),
                    };
                    self.tell_agent(session, &refused);
                }
                true
            }
            _ => false,
        }
    }

    /// a client's `reminder-cancel`: the toolbox cancels it in its agent's file, and the
    /// microspace is listed again (its only answer)
    pub(super) fn reminder_cancel(&mut self, location: &str, stamp: &str, id: &str) {
        if self.settings.anonymous {
            return;
        }
        let Some((dir, _)) = self.microspace_dirs(location) else {
            tracing::warn!("reminder-cancel: no microspace {location}");
            return;
        };
        match conversations::package_of(&dir, stamp) {
            Some(package) => {
                let toolbox = self.settings.toolbox.clone();
                let args = vec![
                    "cancel".to_owned(),
                    "--package".to_owned(),
                    dir.join(&package).display().to_string(),
                    "--id".to_owned(),
                    id.to_owned(),
                ];
                match self.schedules.command.run(&toolbox, &args) {
                    // a call's result waiting outlives the reminder's `fired` entry, and a
                    // one-off call reminder leaves the listing when it runs, so only a cancel
                    // takes the result back (000327)
                    Ok(_) => {
                        let gone = BTreeSet::from([id.to_owned()]);
                        self.schedules_withdraw(location, stamp, &gone);
                    }
                    Err(why) => {
                        tracing::warn!("reminder-cancel {id} of {stamp} in {location}: {why}");
                    }
                }
            }
            None => tracing::warn!("reminder-cancel: agent {stamp} in {location} has no package"),
        }
        self.schedules.loaded.insert(location.to_owned());
        self.schedules_read(location);
        self.schedules_changed(location);
    }

    /// a client's `reminder-enable`: the toolbox switches it in its agent's file, and the
    /// microspace is listed again (its only answer); a refusal is a warning
    pub(super) fn reminder_enable(&mut self, location: &str, stamp: &str, id: &str, enabled: bool) {
        if self.settings.anonymous {
            return;
        }
        let Some((dir, _)) = self.microspace_dirs(location) else {
            tracing::warn!("reminder-enable: no microspace {location}");
            return;
        };
        match conversations::package_of(&dir, stamp) {
            Some(package) => {
                let toolbox = self.settings.toolbox.clone();
                let args = vec![
                    "enable".to_owned(),
                    "--package".to_owned(),
                    dir.join(&package).display().to_string(),
                    "--id".to_owned(),
                    id.to_owned(),
                    if enabled { "--on" } else { "--off" }.to_owned(),
                ];
                if let Err(why) = self.schedules.command.run(&toolbox, &args) {
                    tracing::warn!("reminder-enable {id} of {stamp} in {location}: {why}");
                }
            }
            None => tracing::warn!("reminder-enable: agent {stamp} in {location} has no package"),
        }
        self.schedules.loaded.insert(location.to_owned());
        self.schedules_read(location);
        self.schedules_changed(location);
    }

    /// an agent's display name and its address, as the listing shows them
    fn schedule_names(&self, location: &str, stamp: &str) -> (String, Option<String>) {
        let Some((_, convos)) = self.microspace_dirs(location) else {
            return (stamp.to_owned(), None);
        };
        let name = conversations::entry_by_stamp(&convos, stamp)
            .map_or_else(|| stamp.to_owned(), |entry| conversations::display_name(&entry));
        let address = agents::address_in(&convos, &self.code_of(location), stamp);
        (name, address)
    }

    /// the queued runs of an agent's reminders `gone` are taken off its sessions' queues
    fn schedules_withdraw(&mut self, location: &str, stamp: &str, gone: &BTreeSet<String>) {
        let theirs: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, live)| microspace_of(live) == location)
            .map(|(session, _)| session.clone())
            .filter(|session| self.stamp_of(session).as_deref() == Some(stamp))
            .collect();
        for session in theirs {
            let withdrawn = self
                .sessions
                .get_mut(&session)
                .is_some_and(|live| live.queue.withdraw_schedules(|id| gone.contains(id)));
            if withdrawn {
                self.refresh(&session);
            }
        }
    }

    // ---- an agent's lifecycle ----------------------------------------------------------------

    /// an agent was renamed: its reminders show its new name and address
    pub(super) fn schedules_renamed(&mut self, location: &str, stamp: &str) {
        if !self.reminders_pending(location, stamp) {
            return;
        }
        let (name, address) = self.schedule_names(location, stamp);
        let mut changed = false;
        for prompt in self.schedules.held.get_mut(location).into_iter().flatten() {
            if prompt.stamp == stamp && (prompt.name != name || prompt.address != address) {
                prompt.name.clone_from(&name);
                prompt.address.clone_from(&address);
                changed = true;
            }
        }
        if changed {
            self.schedules_changed(location);
        }
    }

    /// an agent was deleted or archived: its reminders go from the listing with it (its file
    /// went with its package), and any run of theirs still queued
    pub(super) fn schedules_dropped(&mut self, location: &str, stamp: &str) {
        let Some(prompts) = self.schedules.held.get_mut(location) else {
            return;
        };
        let gone: BTreeSet<String> = prompts
            .iter()
            .filter(|p| p.stamp == stamp)
            .map(|p| p.id.clone())
            .collect();
        if gone.is_empty() {
            return;
        }
        prompts.retain(|p| p.stamp != stamp);
        if prompts.is_empty() {
            self.schedules.held.remove(location);
        }
        self.schedules
            .fired
            .retain(|key, _| key.0 != location || key.1 != stamp);
        self.schedules
            .retry
            .retain(|key, _| key.0 != location || key.1 != stamp);
        self.schedules_withdraw(location, stamp, &gone);
        self.schedules_changed(location);
    }

    /// an agent's session ended with reminders' runs waiting (a stop, a crash; a restart has
    /// carried them on): they went with it, so each fires again at the next tick; not as the
    /// harness stops
    pub(super) fn schedules_session_gone(&mut self, live: &Session, reason: EndReason) {
        if reason == EndReason::Shutdown {
            return;
        }
        let ids = live.queue.schedules();
        if ids.is_empty() {
            return;
        }
        let Some(stamp) = resuming::stamp_of(live) else {
            return;
        };
        let location = microspace_of(live);
        let lost = |key: &Fired| key.0 == location && key.1 == stamp && ids.contains(&key.2);
        let before = self.schedules.fired.len();
        self.schedules.fired.retain(|key, _| !lost(key));
        if self.schedules.fired.len() == before {
            return;
        }
        tracing::info!(
            "reminders {} of {stamp} in {location}: their runs went with the session, so fire again",
            ids.join(", ")
        );
        if let Some(prompts) = self.schedules.held.get_mut(&location) {
            for prompt in prompts
                .iter_mut()
                .filter(|p| p.stamp == stamp && ids.contains(&p.id))
            {
                prompt.queued = false;
            }
        }
        self.schedules_changed(&location);
    }

    /// a reminder's run went to its agent: it counts as lost only [`lost_after`] from now
    pub(super) fn schedules_sent(&mut self, session: &str, reminder: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let location = microspace_of(live);
        let Some(stamp) = self.stamp_of(session) else {
            return;
        };
        let now = (self.pacing.clock)();
        for (key, at) in &mut self.schedules.fired {
            if key.0 == location && key.1 == stamp && key.2 == reminder {
                *at = now;
            }
        }
    }

    /// whether a run of the reminder waits on its agent's session
    fn schedule_waiting(&self, location: &str, prompt: &ScheduledPrompt) -> bool {
        self.session_on(location, &prompt.stamp)
            .and_then(|session| self.sessions.get(&session))
            .is_some_and(|live| live.queue.has_schedule(&prompt.id))
    }

    // ---- the timer ---------------------------------------------------------------------------

    /// when a reminder not fired yet comes due (or is tried again): the soonest, never past; a
    /// fired one whose run no session holds, when it counts as lost ([`lost_after`])
    fn schedules_next(&self, location: &str, prompt: &ScheduledPrompt) -> Option<i64> {
        // off: never due, never retried
        if !prompt.enabled {
            return None;
        }
        // a skip the toolbox refused: held at this due time
        let held = self.schedules.skip_failed.get(&running_key(location, prompt));
        if held.is_some_and(|due| *due == prompt.next_due) {
            return None;
        }
        if self.schedules.running.contains_key(&running_key(location, prompt)) {
            return None;
        }
        let key = fired_key(location, prompt);
        let due = match self.schedules.fired.get(&key) {
            Some(_) if self.schedule_waiting(location, prompt) => return None,
            Some(&fired) => fired + lost_after(prompt),
            None => parse_time(&prompt.next_due)?,
        };
        Some(self.schedules.retry.get(&key).map_or(due, |&again| again.max(due)))
    }

    /// when the loop looks again: at the next due time, and at least every [`TICK`] while any
    /// reminder waits to fire (an `Instant` stops while the Mac sleeps; the wall clock doesn't)
    pub(super) fn schedules_deadline(&self) -> Option<Instant> {
        let now = (self.pacing.clock)();
        let soonest = self
            .schedules
            .held
            .iter()
            .flat_map(|(location, prompts)| prompts.iter().map(move |p| (location, p)))
            .filter_map(|(location, prompt)| self.schedules_next(location, prompt))
            .min()?;
        let secs = u64::try_from(soonest - now).unwrap_or(0);
        Some(Instant::now() + TICK.min(Duration::from_secs(secs)))
    }

    /// the held reminders come due at `now`
    fn schedules_due(&self, now: i64) -> Vec<(String, ScheduledPrompt)> {
        self.schedules
            .held
            .iter()
            .flat_map(|(location, prompts)| prompts.iter().map(move |p| (location, p)))
            .filter(|(location, prompt)| {
                self.schedules_next(location, prompt).is_some_and(|at| at <= now)
            })
            .map(|(location, prompt)| (location.clone(), prompt.clone()))
            .collect()
    }

    /// a call's run ended and its file still holds the `next_due` it fired at (the run moved
    /// nothing on): not started again for an interval, so a due time can't fire in a loop
    fn schedule_hold_unmoved(
        &mut self,
        fired: &Fired,
        prompt: &ScheduledPrompt,
        how: &str,
        mark: bool,
    ) {
        let still_unmoved = |hub: &Self| {
            hub.schedules.held.get(&fired.0).is_some_and(|prompts| {
                prompts
                    .iter()
                    .any(|p| p.stamp == fired.1 && p.id == fired.2 && p.next_due == fired.3)
            })
        };
        let key = (fired.0.clone(), fired.1.clone(), fired.2.clone());
        if mark && still_unmoved(self) {
            // 050654: the run didn't move it on (miha's `reminders ran` never ran), so mark it
            // ran here, as for a run that died: it then fires once per due time
            self.reminder_mark_ran(fired);
            // the listing clients hold has the old due time
            self.schedules_reread(&fired.0);
        }
        if !still_unmoved(self) {
            self.schedules.unmoved.remove(&key);
            return;
        }
        {
            let repeats = match self.schedules.unmoved.get(&key) {
                Some((due, n)) if *due == fired.3 => n + 1,
                _ => 1,
            };
            self.schedules.unmoved.insert(key.clone(), (fired.3.clone(), repeats));
            let every = prompt
                .schedule
                .every
                .as_deref()
                .and_then(parse_interval)
                .and_then(|every| i64::try_from(every).ok())
                .unwrap_or(0)
                .max(RETRY_SECS);
            let now = (self.pacing.clock)();
            self.schedules.retry.insert(fired.clone(), now + every);
            // never silent (054520): which run, how it ended, and what the file still holds
            let detail = format!(
                "reminder {} of {} in {}: its call's run ended ({how}) with its next_due unmoved at {}, \
                 so it is held for {every} s; the run's own log says whether it marked it ran",
                fired.2, fired.1, fired.0, fired.3
            );
            tracing::warn!("{detail}");
            self.audit_chore("reminders", false, &detail);
            #[cfg(test)]
            UNMOVED.lock().expect("the unmoved notes").push(detail);
            if repeats >= UNMOVED_LIMIT {
                // nothing moves it: off, never fired in a loop; its agent is told once
                self.schedules.unmoved.remove(&key);
                self.reminder_enable(&fired.0, &fired.1, &fired.2, false);
                let text = format!(
                    "reminder {} was turned off: its call ran {repeats} times and its due time never \
                     moved on. Turn it on again with its on switch once the cause is fixed.",
                    fired.2
                );
                tracing::warn!("{text} (agent {} in {})", fired.1, fired.0);
                self.audit_chore("reminders", false, &text);
                self.schedule_tell(&fired.0, &fired.1, &text);
            }
        }
    }

    /// a line queued on an agent's running session; none if it isn't running
    fn schedule_tell(&mut self, location: &str, stamp: &str, text: &str) {
        let Some(session) = self.schedule_session(location, stamp) else {
            return;
        };
        let Some(live) = self.sessions.get_mut(&session) else {
            return;
        };
        live.queue.push(Source::Schedule, None, text);
        self.submit_if_idle(&session);
        self.refresh(&session);
    }

    /// how many reminders of agents with a session are due by `until` (epoch seconds), overdue
    /// ones too: the ones that keep the Mac awake (`hub::keepawake`)
    pub(super) fn reminders_near(&self, until: i64) -> usize {
        self.schedules
            .held
            .iter()
            .flat_map(|(location, prompts)| prompts.iter().map(move |p| (location, p)))
            .filter(|(location, prompt)| {
                self.session_on(location, &prompt.stamp).is_some()
                    && self.schedules_next(location, prompt).is_some_and(|at| at <= until)
            })
            .count()
    }

    /// the Mac slept since the last pass (the wall clock ran on past the awake clock): one info
    /// line names the gap and the reminders now due, each of which fires once below
    fn schedules_wake_gap(&mut self, now: i64, due: &[(String, ScheduledPrompt)]) {
        let at = std::time::Instant::now();
        self.schedules.suspended = false;
        let Some((wall, then)) = self.schedules.pass.replace((now, at)) else {
            return;
        };
        let awake = at.duration_since(then);
        let Some(gap) = super::keepawake::suspended(now - wall, awake) else {
            return;
        };
        self.schedules.suspended = true;
        // those of an inactive agent are skipped, not fired
        let names: Vec<String> = due
            .iter()
            .filter(|(location, prompt)| self.session_on(location, &prompt.stamp).is_some())
            .map(|(location, prompt)| format!("{location}/{} {}", prompt.stamp, prompt.id))
            .collect();
        // through the sweep log (the harness's log at info), so a test sees it
        (self.sweeping.log)(&super::keepawake::wake_line(gap, now - wall, awake.as_secs(), &names));
    }

    /// every reminder come due fires: its run queued on its agent
    pub(super) fn schedules_tick(&mut self) {
        let now = (self.pacing.clock)();
        let mut due = self.schedules_due(now);
        self.schedules_wake_gap(now, &due);
        // the files are read before firing: a reminder cancelled or moved on there (by its agent,
        // or by a client the harness wasn't told of) never fires from a stale listing (143437)
        let places: BTreeSet<String> = due.iter().map(|(location, _)| location.clone()).collect();
        let mut changed = BTreeSet::new();
        for location in places {
            if self.schedules_read(&location) {
                changed.insert(location);
            }
        }
        if !changed.is_empty() {
            due = self.schedules_due(now);
        }
        for (location, prompt) in due {
            let key = fired_key(&location, &prompt);
            // due while its agent is inactive: skipped, never fired late, and no agent started
            if self.session_on(&location, &prompt.stamp).is_none() {
                if self.schedule_elsewhere(&location, &prompt.stamp)
                    || self.resume_holds(&location, &prompt.stamp)
                {
                    // another window's harness fires it; or it fires once resumed
                    self.schedules.retry.insert(key, now + RETRY_SECS);
                } else if self.schedule_skip(&location, &prompt) {
                    changed.insert(location);
                }
                continue;
            }
            // said once, not at every retry
            if self.schedules.fired.contains_key(&key) && !self.schedules.retry.contains_key(&key) {
                tracing::warn!(
                    "reminder {} of {} in {location}: its run of {} was lost (its agent never started it), so fires again",
                    prompt.id,
                    prompt.stamp,
                    prompt.next_due
                );
            }
            if prompt.call.is_some() {
                if self.schedule_call_fire(&location, &prompt, now) {
                    changed.insert(location);
                }
                continue;
            }
            if self.schedule_fire(&location, &prompt, now) {
                changed.insert(location);
            }
        }
        for location in changed {
            self.schedules_changed(&location);
        }
        // only this pass's firings say the host was suspended, not a run between passes
        self.schedules.suspended = false;
    }

    /// a held reminder, to change its listing
    fn schedule_held(&mut self, location: &str, prompt: &ScheduledPrompt) -> Option<&mut ScheduledPrompt> {
        self.schedules
            .held
            .get_mut(location)?
            .iter_mut()
            .find(|p| p.stamp == prompt.stamp && p.id == prompt.id)
    }

    /// a reminder fired at `now`: its run queued on its agent, and `queued` in the listing; false
    /// when there is no agent for it (tried again a minute on)
    fn schedule_fire(&mut self, location: &str, prompt: &ScheduledPrompt, now: i64) -> bool {
        let key = fired_key(location, prompt);
        if !self.schedule_run(location, prompt) {
            self.schedules.retry.insert(key, now + RETRY_SECS);
            return false;
        }
        self.schedules.retry.remove(&key);
        self.schedules.fired.insert(key, now);
        if let Some(held) = self.schedule_held(location, prompt) {
            held.queued = true;
        }
        true
    }

    /// a call reminder fired at `now`: its short-lived run started, and `running` in the listing;
    /// none for a stopped or held agent, and none while no package is found (each tried again a
    /// minute on); a run that couldn't start is recorded as one that died, and wakes its agent;
    /// whether its listing changed
    fn schedule_call_fire(&mut self, location: &str, prompt: &ScheduledPrompt, now: i64) -> bool {
        let key = fired_key(location, prompt);
        match self.schedule_call(location, prompt, prompt.timeout_secs()) {
            Called::Started => {
                self.schedules.retry.remove(&key);
                if let Some(held) = self.schedule_held(location, prompt) {
                    held.running = true;
                }
                true
            }
            Called::NoPackage => {
                self.schedules.retry.insert(key, now + RETRY_SECS);
                false
            }
            Called::Failed(why) => {
                // not again before a minute, should the toolbox fail to move it on too
                self.schedules.retry.insert(key.clone(), now + RETRY_SECS);
                self.reminder_died(&key);
                let run = ReminderRun {
                    exit: -1,
                    stderr: format!("the reminder's run couldn't start: {why}"),
                    ..ReminderRun::default()
                };
                self.reminder_wake(location, prompt, &run);
                self.schedules_read(location)
            }
        }
    }

    /// whether an agent with no session of its own is held by a harness of another window:
    /// that harness fires its reminders, so this one neither fires nor skips them
    fn schedule_elsewhere(&self, location: &str, stamp: &str) -> bool {
        if self.session_on(location, stamp).is_some() {
            return false;
        }
        let Some((dir, convos)) = self.microspace_dirs(location) else {
            return false;
        };
        conversations::entry_by_stamp(&convos, stamp)
            .is_some_and(|entry| conversations::held(&dir, &entry.id))
    }

    /// a reminder due while its agent is inactive: the toolbox moves it on (a one-off is
    /// dropped), the microspace is read again and the skip audited; true when the listing
    /// changed. A skip the toolbox refuses holds the reminder where it is, warned once
    fn schedule_skip(&mut self, location: &str, prompt: &ScheduledPrompt) -> bool {
        let key = running_key(location, prompt);
        let package = self
            .microspace_dirs(location)
            .and_then(|(dir, _)| conversations::package_of(&dir, &prompt.stamp).map(|p| dir.join(p)));
        let outcome = match package {
            Some(package) => {
                let toolbox = self.settings.toolbox.clone();
                let args = vec![
                    "skip".to_owned(),
                    "--package".to_owned(),
                    package.display().to_string(),
                    "--id".to_owned(),
                    prompt.id.clone(),
                ];
                self.schedules.command.run(&toolbox, &args)
            }
            None => Err("the agent has no package".to_owned()),
        };
        if let Err(why) = outcome {
            let detail = format!(
                "reminder {} of {} in {location}: due while its agent is inactive, but its skip failed ({why}), so it is held and never fired",
                prompt.id, prompt.stamp
            );
            tracing::warn!("{detail}");
            self.audit_chore("reminders", false, &detail);
            self.schedules.skip_failed.insert(key, prompt.next_due.clone());
            return false;
        }
        self.schedules.skip_failed.remove(&key);
        let fired = fired_key(location, prompt);
        self.schedules.fired.remove(&fired);
        self.schedules.retry.remove(&fired);
        self.audit_skipped(location, prompt);
        tracing::info!(
            "reminder {} of {} in {location}: skipped, its agent is inactive",
            prompt.id,
            prompt.stamp
        );
        self.schedules_read(location);
        true
    }

    /// a reminder's run onto its agent's queue, the agent started for it if need be, and its
    /// audit entry; false when there is no agent for it
    fn schedule_run(&mut self, location: &str, prompt: &ScheduledPrompt) -> bool {
        let Some(session) = self.schedule_session(location, &prompt.stamp) else {
            tracing::warn!(
                "no agent for reminder {} in {location}: tried again in a minute",
                prompt.id
            );
            return false;
        };
        let Some(live) = self.sessions.get_mut(&session) else {
            return false;
        };
        if !live.queue.has_schedule(&prompt.id) {
            live.queue.push_schedule(&prompt.id, &store::run_text(prompt));
        }
        self.audit_reminder(location, prompt);
        let note = format!("reminder: {} queued on {session}", prompt.id);
        macroharness_sessions::trace::note(&session, &note);
        self.submit_if_idle(&session);
        self.refresh(&session);
        true
    }

    /// the session of the agent a run is for: its running one; a reminder starts none
    fn schedule_session(&self, location: &str, stamp: &str) -> Option<SessionId> {
        self.session_on(location, stamp)
    }

    // ---- a call reminder's short-lived run ------------------------------------------------------

    /// starts a call reminder's short-lived run, given `timeout` seconds (killed [`KILL_GRACE`]
    /// past it); its end comes back as a [`HubMsg::ReminderRan`]
    fn schedule_call(&mut self, location: &str, prompt: &ScheduledPrompt, timeout: u64) -> Called {
        let Some((dir, _)) = self.microspace_dirs(location) else {
            return Called::NoPackage;
        };
        let Some(package) = conversations::package_of(&dir, &prompt.stamp) else {
            tracing::warn!(
                "reminder {} of {} in {location}: its agent has no package",
                prompt.id,
                prompt.stamp
            );
            return Called::NoPackage;
        };
        let fired = fired_key(location, prompt);
        let tx = self.tx.clone();
        let mica = self.settings.mica.clone();
        let limit = Duration::from_secs(timeout) + KILL_GRACE;
        let started = self.schedules.runner.start(
            &mica,
            &dir,
            &dir.join(package),
            &prompt.id,
            limit,
            Box::new(move |ended| {
                let _ = tx.send(HubMsg::ReminderRan { fired, ended });
            }),
        );
        match started {
            Ok(()) => {
                self.schedules
                    .running
                    .insert(running_key(location, prompt), prompt.clone());
                self.audit_reminder(location, prompt);
                let note = format!("reminder: {} ran its call", prompt.id);
                tracing::info!("{note} (agent {} in {location})", prompt.stamp);
                Called::Started
            }
            Err(why) => {
                tracing::warn!("reminder {} of {} in {location}: {why}", prompt.id, prompt.stamp);
                Called::Failed(why)
            }
        }
    }

    /// as the harness stops: every run still going is killed (its reminder is due again at the
    /// next start, since its file hasn't moved it on)
    pub(super) fn schedules_stopping(&mut self) {
        self.schedules.runner.stop_all();
        self.schedules.running.clear();
    }

    /// a call reminder's run ended: no longer running, its result acted on, and its agent's file
    /// read again (the run marked it ran and recorded its exit)
    pub(super) fn reminder_ran(&mut self, fired: (String, String, String, String), ended: RunEnded) {
        let (location, stamp, id, _) = fired.clone();
        let started = self
            .schedules
            .running
            .remove(&(location.clone(), stamp.clone(), id.clone()));
        let how = match (ended.killed, ended.code) {
            (true, _) => "killed at its limit".to_owned(),
            (false, Some(code)) => format!("exit {code}"),
            (false, None) => "by a signal".to_owned(),
        };
        tracing::info!("reminder {id} of {stamp} in {location}: its run ended ({how})");
        // none as the harness stops: its runs were killed, and nothing more is done
        let Some(prompt) = started else {
            self.schedules_reread(&location);
            return;
        };
        let needs_session = result_of(&ended).is_some_and(|run| run.needs_session);
        match result_of(&ended) {
            Some(run) if run.needs_session => {
                // a gate asked: its agent's session runs the call, as a plain reminder's line
                self.schedules_read(&location);
                let now = (self.pacing.clock)();
                let current = self
                    .schedules_in(&location)
                    .iter()
                    .find(|p| p.stamp == stamp && p.id == id)
                    .cloned();
                if let Some(current) = current {
                    self.schedule_fire(&location, &current, now);
                }
                self.schedules_changed(&location);
            }
            Some(run) => {
                if run.wakes() {
                    self.reminder_wake(&location, &prompt, &run);
                }
                self.schedules_reread(&location);
            }
            None => {
                let why = ended.stderr.lines().find(|line| !line.trim().is_empty()).unwrap_or("");
                tracing::warn!(
                    "reminder {id} of {stamp} in {location}: its run left no result (stderr: {why})"
                );
                self.reminder_died(&fired);
                self.reminder_wake(&location, &prompt, &died_run(&ended));
                self.schedules_reread(&location);
            }
        }
        // a gate's run leaves `next_due` for the session to move on (it marks it ran as it runs
        // the call), so only a run that ran is checked
        if !needs_session {
            // a run that died was marked ran above
            self.schedule_hold_unmoved(&fired, &prompt, &how, result_of(&ended).is_some());
        }
    }

    /// a call's result wakes its agent: the `call_text` line queued on its session, started for it
    /// if need be; the line carries no reminder id, since the run marked it ran
    fn reminder_wake(&mut self, location: &str, prompt: &ScheduledPrompt, run: &ReminderRun) {
        let Some(session) = self.schedule_session(location, &prompt.stamp) else {
            let detail = format!(
                "reminder {} of {} in {location}: its call's result found no running agent to wake, so it was dropped",
                prompt.id, prompt.stamp
            );
            tracing::warn!("{detail}");
            self.audit_chore("reminders", false, &detail);
            self.audit_skipped(location, prompt);
            return;
        };
        let Some(live) = self.sessions.get_mut(&session) else {
            return;
        };
        // the newest result replaces the reminder's older one still waiting (000327)
        let (_, replaced) = live
            .queue
            .replace_call_result(&prompt.id, &call_text(prompt, run));
        let mut note = format!("reminder: {}'s call result queued on {session}", prompt.id);
        if replaced > 0 {
            note.push_str(&format!(", replaced {replaced} older"));
            tracing::info!("{note}");
        }
        macroharness_sessions::trace::note(&session, &note);
        self.submit_if_idle(&session);
        self.refresh(&session);
    }

    /// a run that died without a result: the toolbox records its exit as `-1`, and marks it ran
    /// if its file still holds the `next_due` it fired at (the run died before it could), so the
    /// same due time never fires twice
    fn reminder_died(&mut self, fired: &(String, String, String, String)) {
        let (location, stamp, id, next_due) = fired;
        let Some((dir, _)) = self.microspace_dirs(location) else {
            return;
        };
        let Some(package) = conversations::package_of(&dir, stamp) else {
            return;
        };
        let package = dir.join(package);
        let toolbox = self.settings.toolbox.clone();
        let args = |verb: &str| {
            vec![
                verb.to_owned(),
                "--package".to_owned(),
                package.display().to_string(),
                "--id".to_owned(),
                id.clone(),
            ]
        };
        let mut exit = args("exit");
        exit.extend(["--code".to_owned(), "-1".to_owned()]);
        if let Err(why) = self.schedules.command.run(&toolbox, &exit) {
            tracing::warn!("reminders exit {id} of {stamp} in {location}: {why}");
        }
        let (reminders, _) = store::read(&package);
        let unmoved = reminders
            .iter()
            .any(|reminder| reminder.id == *id && reminder.next_due == *next_due);
        if unmoved {
            self.reminder_mark_ran(fired);
        }
    }

    /// the toolbox's `reminders ran` for a fired reminder (logged if it fails)
    fn reminder_mark_ran(&mut self, fired: &Fired) {
        let (location, stamp, id, _) = fired;
        let Some((dir, _)) = self.microspace_dirs(location) else {
            return;
        };
        let Some(package) = conversations::package_of(&dir, stamp) else {
            return;
        };
        let toolbox = self.settings.toolbox.clone();
        let args = vec![
            "ran".to_owned(),
            "--package".to_owned(),
            dir.join(package).display().to_string(),
            "--id".to_owned(),
            id.clone(),
        ];
        if let Err(why) = self.schedules.command.run(&toolbox, &args) {
            tracing::warn!("reminders ran {id} of {stamp} in {location}: {why}");
        }
    }

    /// a reminder's audit entry: `reminder` `fired`, with its id, label, `late_secs` and, in a
    /// pass that found a wake gap, `host_suspended`
    fn audit_reminder(&self, location: &str, prompt: &ScheduledPrompt) {
        self.audit_reminder_event(location, prompt, EVENT_FIRED, None);
    }

    /// `reminder` `skipped`: due or its result ready while its agent is inactive; its id, its
    /// label and why
    fn audit_skipped(&self, location: &str, prompt: &ScheduledPrompt) {
        self.audit_reminder_event(location, prompt, EVENT_REMINDER_SKIPPED, Some(WHY_INACTIVE));
    }

    fn audit_reminder_event(
        &self,
        location: &str,
        prompt: &ScheduledPrompt,
        event: &str,
        why: Option<&str>,
    ) {
        if !self.audit.is_on() {
            return;
        }
        let Some((dir, convos)) = self.microspace_dirs(location) else {
            return;
        };
        let address = agents::audit_address_in(&convos, &self.code_of(location), &prompt.stamp);
        let who = Who::new(Some(&address), Some(&prompt.stamp), &dir.display().to_string());
        let mut list = vec![
            ("event", json!(event)),
            ("id", json!(prompt.id)),
            ("label", json!(prompt.label)),
        ];
        if let Some(why) = why {
            list.push(("why", json!(why)));
        }
        if event == EVENT_FIRED {
            // now minus the `next_due` it fired at; 0 when on time
            let now = (self.pacing.clock)();
            let late = parse_time(&prompt.next_due).map_or(0, |due| (now - due).max(0));
            list.push((FIELD_LATE_SECS, json!(late)));
            if self.schedules.suspended {
                list.push((FIELD_HOST_SUSPENDED, json!(true)));
            }
        }
        let entry = fields(list);
        self.audit.append(who, KIND_REMINDER, entry);
    }
}
