//! Declared processes, running (docs/protocol.md, "Declared processes"):
//! the curated scripts the microspaces name (`macroharness_spaces::processes`
//! reads them), run as the harness's children on their own thread, so
//! FXMacroscope owns every long-running process of the suite and they stop
//! when it quits.
//!
//! - **How:** the hub's launch step (`--declared-launch`, `macroharness_spaces::launch`), which execs the
//!   chain's python as `<python> -I <script> <args>` (a sandboxed one: the toolbox's `--declared`), in the microspace's root, in a
//!   process group of its own, stdin null, stdout and stderr appended to its
//!   log; `FX_MACROHARNESS_PROCESS=<name>` tells it the harness runs it
//! - **One harness runs it:** a `flock` on its lock file, beside the log,
//!   which holds its pid; a second harness of the macrospace shows it
//!   `elsewhere` and tries the lock each minute, so it takes over when the
//!   first one ends. The lock's descriptor is close-on-exec, so the child
//!   never holds it
//! - **An orphan** (a child a killed harness left running) is stopped when
//!   the lock is taken: the pid in the lock file, if it lives and runs the
//!   declared script, with its group (SIGTERM, then SIGKILL after the grace)
//! - **Restarts:** 1 s after an exit, doubling each time; reset after 10
//!   minutes running; five exits within 10 minutes make it `failed`, tried
//!   again every 10 minutes (`Timing`)
//! - **Stopping:** at the harness's end, SIGTERM to every group, SIGKILL to
//!   any left after the grace, before `stop` returns
//! - **Reports:** each change of the rows (`Report::Rows`) and each start,
//!   exit, restart, failure and stop (`Report::Audit`)

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek, SeekFrom, Write as _};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use macroharness_wire::processes::{ProcessRow, ProcessState};

/// the variable that tells a script the harness runs it: its name
pub const ENV: &str = "FX_MACROHARNESS_PROCESS";
/// the folder of a macrospace's process logs and locks: `<state>/
/// macroharness/processes/<root key>/`
pub fn logs_dir(state_dir: &Path, root_key: &str) -> PathBuf {
    state_dir
        .join("macroharness")
        .join("processes")
        .join(root_key)
}

/// a declared process to run
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// the microspace's location, as `browse` gives it
    pub microspace: String,
    /// the microspace's root, where it runs
    pub dir: PathBuf,
    pub name: String,
    /// its label in the apps, when the declaration gives one
    pub title: Option<String>,
    /// the script, absolute
    pub script: PathBuf,
    pub args: Vec<String>,
    /// how to run it in the sandbox, through the toolbox; none: on the host
    pub sandbox: Option<Sandbox>,
}

/// a sandboxed process's launch: the links the hub fenced for it, which the launch step passes to the toolbox
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sandbox {
    /// the arguments `Fencing::fence` adds (`--links JSON`), or none when the toolbox takes no links
    pub links: Vec<String>,
}

impl Spec {
    /// its log and lock files' stem: `<microspace>-<name>`, the location's
    /// `/`s made `-`
    fn stem(&self) -> String {
        format!("{}-{}", self.microspace.replace('/', "-"), self.name)
    }
}

/// the supervisor's times
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// the first wait before a restart, doubled after each
    pub backoff: Duration,
    /// a run this long resets the backoff, and exits older than this no
    /// longer count to `limit`
    pub steady: Duration,
    /// this many exits within `steady` make it `failed`
    pub limit: usize,
    /// a `failed` process is tried again this long after
    pub retry_failed: Duration,
    /// a lock another harness holds is tried again this long after
    pub retry_lock: Duration,
    /// SIGTERM, then SIGKILL this long after
    pub grace: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            backoff: Duration::from_secs(1),
            steady: Duration::from_secs(600),
            limit: 5,
            retry_failed: Duration::from_secs(600),
            retry_lock: Duration::from_secs(60),
            grace: Duration::from_secs(5),
        }
    }
}

/// how the supervisor runs them
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// the hub's own program, which runs the launch step (`--declared-launch`)
    pub launcher: PathBuf,
    /// the toolbox's program, for a sandboxed process
    pub toolbox: PathBuf,
    /// where the logs and locks go (`logs_dir`)
    pub logs: PathBuf,
    pub timing: Timing,
}

/// what the supervisor tells the hub
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    /// every process's row, whole, after a change
    Rows(Vec<ProcessRow>),
    /// a record for the audit trail
    Audit(Record),
}

/// one start, exit, restart, failure or stop
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub microspace: String,
    pub name: String,
    /// `started`, `exited`, `restarted`, `failed`, `stopped`, `elsewhere`,
    /// `orphan-stopped` or `start-failed`
    pub event: &'static str,
    pub pid: Option<u32>,
    /// an exit's code (absent: ended by a signal)
    pub code: Option<i32>,
    /// why, for `start-failed`
    pub detail: Option<String>,
    /// the process's log file
    pub log: PathBuf,
    /// a client stopped it: an `exited` of a halted process is no failure
    pub halted: bool,
}

enum Ctl {
    Exited {
        index: usize,
        generation: u64,
        code: Option<i32>,
    },
    Stop,
    /// a client's Stop of one process: it stays stopped until `StartOne`
    StopOne { microspace: String, name: String },
    /// a client's Start of a process it stopped
    StartOne { microspace: String, name: String },
}

/// the declared processes, run on their own thread until `stop`
pub struct Supervisor {
    tx: Sender<Ctl>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    /// start every spec (none: a thread that only waits for `stop`)
    pub fn start(
        config: Config,
        specs: Vec<Spec>,
        report: impl Fn(Report) + Send + 'static,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(&config.logs)?;
        let (tx, rx) = mpsc::channel();
        let waiters = tx.clone();
        let thread = thread::Builder::new()
            .name("declared-processes".into())
            .spawn(move || {
                let mut run = Run {
                    entries: specs.into_iter().map(|spec| Entry::new(spec, &config)).collect(),
                    config,
                    tx: waiters,
                    report: Box::new(report),
                };
                run.serve(&rx);
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    /// stop one process (SIGTERM, then SIGKILL after the grace): it is not
    /// restarted, backoff or retry, until `start_process`; its row says
    /// `stopped` once it is gone
    pub fn stop_process(&self, microspace: &str, name: &str) {
        let _ = self.tx.send(Ctl::StopOne {
            microspace: microspace.to_owned(),
            name: name.to_owned(),
        });
    }

    /// start a process `stop_process` stopped, with a fresh backoff
    pub fn start_process(&self, microspace: &str, name: &str) {
        let _ = self.tx.send(Ctl::StartOne {
            microspace: microspace.to_owned(),
            name: name.to_owned(),
        });
    }

    /// start stopping them all (SIGTERM, then SIGKILL after the grace),
    /// and return at once: `stop` waits
    pub fn begin_stop(&self) {
        let _ = self.tx.send(Ctl::Stop);
    }

    /// stop them all (SIGTERM, then SIGKILL after the grace), and return
    /// once they are gone
    pub fn stop(&mut self) {
        self.begin_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Entry {
    spec: Spec,
    log: PathBuf,
    lock_path: PathBuf,
    /// the lock, held from when it is taken to the end
    lock: Option<File>,
    pid: Option<u32>,
    /// which spawn an exit is of: a late one of an older spawn is dropped
    generation: u64,
    state: ProcessState,
    exits: VecDeque<Instant>,
    delay: Duration,
    started_at: Option<Instant>,
    /// when to start it, or try the lock, next
    due: Option<Instant>,
    /// a client stopped it: it stays stopped until a client starts it
    halted: bool,
    /// when to SIGKILL a process a client stopped, if it is still there
    kill_at: Option<Instant>,
}

impl Entry {
    fn new(spec: Spec, config: &Config) -> Self {
        let stem = spec.stem();
        Self {
            log: config.logs.join(format!("{stem}.log")),
            lock_path: config.logs.join(format!("{stem}.lock")),
            spec,
            lock: None,
            pid: None,
            generation: 0,
            state: ProcessState::Restarting,
            exits: VecDeque::new(),
            delay: config.timing.backoff,
            started_at: None,
            due: Some(Instant::now()),
            halted: false,
            kill_at: None,
        }
    }

    fn row(&self) -> ProcessRow {
        ProcessRow {
            name: self.spec.name.clone(),
            title: self.spec.title.clone(),
            microspace: self.spec.microspace.clone(),
            state: self.state,
            pid: self.pid,
            log: self.log.display().to_string(),
        }
    }
}

struct Run {
    entries: Vec<Entry>,
    config: Config,
    tx: Sender<Ctl>,
    report: Box<dyn Fn(Report) + Send>,
}

impl Run {
    fn serve(&mut self, rx: &mpsc::Receiver<Ctl>) {
        self.tick(Instant::now());
        loop {
            let wait = self
                .entries
                .iter()
                .flat_map(|entry| [entry.due, entry.kill_at])
                .flatten()
                .min()
                .map_or(Duration::from_secs(3600), |at| {
                    at.saturating_duration_since(Instant::now())
                });
            match rx.recv_timeout(wait) {
                Ok(Ctl::Exited {
                    index,
                    generation,
                    code,
                }) => self.exited(index, generation, code, Instant::now()),
                Ok(Ctl::StopOne { microspace, name }) => {
                    self.halt(&microspace, &name, Instant::now());
                }
                Ok(Ctl::StartOne { microspace, name }) => {
                    self.resume(&microspace, &name, Instant::now());
                }
                Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick(Instant::now());
        }
        self.stop_all(rx);
    }

    /// everything due: a start, a restart, a retry, a try of the lock
    fn tick(&mut self, now: Instant) {
        let mut changed = false;
        for index in 0..self.entries.len() {
            if self.entries[index].kill_at.is_some_and(|at| at <= now) {
                self.entries[index].kill_at = None;
                if let Some(pid) = self.entries[index].pid {
                    signal_group(pid, libc::SIGKILL);
                }
            }
            let due = self.entries[index].due.is_some_and(|at| at <= now);
            if due {
                self.entries[index].due = None;
                self.start(index, now);
                changed = true;
            }
        }
        if changed {
            self.rows();
        }
    }

    fn find(&self, microspace: &str, name: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.spec.microspace == microspace && entry.spec.name == name)
    }

    /// a client's Stop: a running process gets SIGTERM, then SIGKILL after
    /// the grace, and its exit leaves it `stopped`; any other is `stopped`
    /// at once, with no start or retry due
    fn halt(&mut self, microspace: &str, name: &str, now: Instant) {
        let Some(index) = self.find(microspace, name) else {
            return;
        };
        let grace = self.config.timing.grace;
        let entry = &mut self.entries[index];
        if entry.halted {
            return;
        }
        entry.halted = true;
        entry.due = None;
        let running = entry.pid;
        match running {
            Some(pid) => {
                signal_group(pid, libc::SIGTERM);
                entry.kill_at = Some(now + grace);
            }
            None => {
                entry.state = ProcessState::Stopped;
            }
        }
        self.audit(index, "stop-asked", None, None);
        if running.is_none() {
            self.rows();
        }
    }

    /// a client's Start of a stopped process: a fresh backoff, started now
    fn resume(&mut self, microspace: &str, name: &str, now: Instant) {
        let Some(index) = self.find(microspace, name) else {
            return;
        };
        let backoff = self.config.timing.backoff;
        let entry = &mut self.entries[index];
        if !entry.halted {
            return;
        }
        entry.halted = false;
        entry.kill_at = None;
        entry.exits.clear();
        entry.delay = backoff;
        // one still going down (SIGTERM sent) is started when it is gone
        let gone = entry.pid.is_none();
        if gone {
            entry.state = ProcessState::Restarting;
            entry.due = Some(now);
        }
        self.audit(index, "start-asked", None, None);
        if gone {
            self.tick(now);
        }
    }

    fn rows(&self) {
        let rows = self.entries.iter().map(Entry::row).collect();
        (self.report)(Report::Rows(rows));
    }

    fn audit(&self, index: usize, event: &'static str, code: Option<i32>, detail: Option<String>) {
        let entry = &self.entries[index];
        (self.report)(Report::Audit(Record {
            microspace: entry.spec.microspace.clone(),
            name: entry.spec.name.clone(),
            event,
            pid: entry.pid,
            code,
            detail,
            log: entry.log.clone(),
            halted: entry.halted,
        }));
    }

    /// take the lock (else `elsewhere`), stop an orphan, then spawn
    fn start(&mut self, index: usize, now: Instant) {
        let timing = self.config.timing;
        let entry = &mut self.entries[index];
        if entry.lock.is_none() {
            match take_lock(&entry.lock_path) {
                Ok(Some(lock)) => {
                    let orphan = stop_orphan(&lock, &entry.spec, timing.grace);
                    entry.lock = Some(lock);
                    if let Some(pid) = orphan {
                        let (microspace, name) =
                            (entry.spec.microspace.clone(), entry.spec.name.clone());
                        let log = entry.log.clone();
                        (self.report)(Report::Audit(Record {
                            microspace,
                            name,
                            event: "orphan-stopped",
                            pid: Some(pid),
                            code: None,
                            detail: None,
                            log,
                            halted: false,
                        }));
                    }
                }
                Ok(None) => {
                    let first = entry.state != ProcessState::Elsewhere;
                    entry.state = ProcessState::Elsewhere;
                    entry.due = Some(now + timing.retry_lock);
                    if first {
                        self.audit(index, "elsewhere", None, None);
                    }
                    return;
                }
                Err(error) => {
                    entry.state = ProcessState::Failed;
                    entry.due = Some(now + timing.retry_failed);
                    let detail = format!("can't open {}: {error}", entry.lock_path.display());
                    self.audit(index, "start-failed", None, Some(detail));
                    return;
                }
            }
        }
        let entry = &mut self.entries[index];
        let event = match entry.state {
            ProcessState::Failed => {
                entry.exits.clear();
                entry.delay = timing.backoff;
                "restarted"
            }
            ProcessState::Restarting if entry.generation > 0 => "restarted",
            _ => "started",
        };
        match spawn(&entry.spec, &entry.log, &self.config.launcher, &self.config.toolbox) {
            Ok(child) => {
                let pid = child.id();
                entry.generation += 1;
                entry.pid = Some(pid);
                entry.state = ProcessState::Running;
                entry.started_at = Some(now);
                if let Some(lock) = entry.lock.as_mut() {
                    write_pid(lock, pid);
                }
                let (tx, generation) = (self.tx.clone(), entry.generation);
                wait_for(child, move |code| {
                    let _ = tx.send(Ctl::Exited {
                        index,
                        generation,
                        code,
                    });
                });
                self.audit(index, event, None, None);
            }
            Err(error) => {
                entry.generation += 1;
                let detail = format!("can't start {}: {error}", self.config.launcher.display());
                self.audit(index, "start-failed", None, Some(detail));
                // as an exit straight away: it backs off, then fails
                self.exited(index, self.entries[index].generation, None, now);
            }
        }
    }

    fn exited(&mut self, index: usize, generation: u64, code: Option<i32>, now: Instant) {
        let timing = self.config.timing;
        let Some(entry) = self.entries.get_mut(index) else {
            return;
        };
        if entry.generation != generation {
            return;
        }
        let ran_steady = entry
            .started_at
            .take()
            .is_some_and(|at| now.duration_since(at) >= timing.steady);
        if entry.pid.is_some() {
            self.audit(index, "exited", code, None);
        }
        let entry = &mut self.entries[index];
        entry.pid = None;
        entry.kill_at = None;
        if entry.halted {
            entry.state = ProcessState::Stopped;
            entry.due = None;
            self.rows();
            return;
        }
        if ran_steady {
            entry.exits.clear();
            entry.delay = timing.backoff;
        }
        entry.exits.push_back(now);
        while entry
            .exits
            .front()
            .is_some_and(|at| now.duration_since(*at) >= timing.steady)
        {
            entry.exits.pop_front();
        }
        if entry.exits.len() >= timing.limit {
            entry.state = ProcessState::Failed;
            entry.due = Some(now + timing.retry_failed);
            self.audit(index, "failed", None, None);
        } else {
            entry.state = ProcessState::Restarting;
            entry.due = Some(now + entry.delay);
            entry.delay = entry.delay.saturating_mul(2);
        }
        self.rows();
    }

    /// SIGTERM to every running group, SIGKILL to every group with anything
    /// left in it after the grace (a grandchild may outlive its leader),
    /// then the last exits read
    fn stop_all(&mut self, rx: &mpsc::Receiver<Ctl>) {
        let running: Vec<(usize, u32)> = (0..self.entries.len())
            .filter_map(|index| self.entries[index].pid.map(|pid| (index, pid)))
            .collect();
        for &(_, pid) in &running {
            signal_group(pid, libc::SIGTERM);
        }
        let grace = Instant::now() + self.config.timing.grace;
        self.await_exits(rx, grace);
        let groups: Vec<u32> = running.iter().map(|&(_, pid)| pid).collect();
        if !groups_gone(&groups, grace) {
            for &pid in &groups {
                signal_group(pid, libc::SIGKILL);
            }
        }
        self.await_exits(rx, Instant::now() + Duration::from_secs(2));
        for (index, pid) in running {
            let entry = &mut self.entries[index];
            entry.pid = None;
            entry.due = None;
            let entry = &self.entries[index];
            (self.report)(Report::Audit(Record {
                microspace: entry.spec.microspace.clone(),
                name: entry.spec.name.clone(),
                event: "stopped",
                pid: Some(pid),
                code: None,
                detail: None,
                log: entry.log.clone(),
                halted: false,
            }));
        }
        for entry in &mut self.entries {
            entry.lock = None;
        }
    }

    /// read exits until every process is gone or `until`
    fn await_exits(&mut self, rx: &mpsc::Receiver<Ctl>, until: Instant) {
        while self.entries.iter().any(|entry| entry.pid.is_some()) {
            let wait = until.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return;
            }
            match rx.recv_timeout(wait) {
                Ok(Ctl::Exited {
                    index, generation, ..
                }) => {
                    let entry = &mut self.entries[index];
                    if entry.generation == generation {
                        entry.pid = None;
                    }
                }
                // the harness is quitting: a client's Stop or Start of one process no longer matters
                Ok(Ctl::Stop | Ctl::StopOne { .. } | Ctl::StartOne { .. }) => {}
                Err(_) => return,
            }
        }
    }
}

/// the lock file, opened close-on-exec (std's default) and locked; `None`
/// when another holds it
pub(crate) fn take_lock(path: &Path) -> std::io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    // SAFETY: flock on a descriptor this function owns
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if locked == 0 {
        return Ok(Some(file));
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(None)
    } else {
        Err(error)
    }
}

fn write_pid(lock: &mut File, pid: u32) {
    let _ = lock.set_len(0);
    let _ = lock.seek(SeekFrom::Start(0));
    let _ = writeln!(lock, "{pid}");
}

/// the pid in a lock file just taken: if it lives and runs `spec` as
/// `spawn` starts it, it is a killed harness's orphan, stopped now with its
/// group
fn stop_orphan(lock: &File, spec: &Spec, grace: Duration) -> Option<u32> {
    let mut text = String::new();
    let mut reader = lock;
    let _ = reader.seek(SeekFrom::Start(0));
    reader.read_to_string(&mut text).ok()?;
    let pid: u32 = text.trim().parse().ok()?;
    if pid == 0 || !alive(pid) || !runs(pid, &spec.script, &spec.args) {
        return None;
    }
    signal_group(pid, libc::SIGTERM);
    if !groups_gone(&[pid], Instant::now() + grace) {
        signal_group(pid, libc::SIGKILL);
    }
    Some(pid)
}

fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists
    unsafe { libc::kill(pid, 0) == 0 }
}

/// signal the process group `pid` leads (each declared process leads its
/// own, from `process_group(0)`), even once `pid` itself has gone: a group
/// id isn't reused while the group has a member; whether it had one
fn signal_group(pid: u32, signal: libc::c_int) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        // -0 would be the harness's own group
        return false;
    }
    // SAFETY: a plain syscall on a process group
    unsafe { libc::kill(-pid, signal) == 0 }
}

/// wait until every group `pids` lead is empty, or `until`; whether they are
fn groups_gone(pids: &[u32], until: Instant) -> bool {
    loop {
        if pids.iter().all(|&pid| !signal_group(pid, 0)) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// whether `pid` runs `script` as `spawn` starts it: its arguments end
/// `-I <script> <args...>`, which an editor open on the script would not
/// (macOS: `KERN_PROCARGS2`, which shows no other process's environment,
/// so the name in `ENV` can't be checked)
pub(crate) fn runs(pid: u32, script: &Path, args: &[String]) -> bool {
    let Some(have) = arguments(pid) else {
        return false;
    };
    let mut want: Vec<&[u8]> = vec![b"-I".as_slice(), script.as_os_str().as_encoded_bytes()];
    want.extend(args.iter().map(|arg| arg.as_bytes()));
    let Some(from) = have.len().checked_sub(want.len()) else {
        return false;
    };
    have[from..]
        .iter()
        .zip(&want)
        .all(|(have, want)| have.as_slice() == *want)
}

/// a process's arguments, from `KERN_PROCARGS2`: argc (a C int), the
/// executable's path, NUL padding, then argc NUL-ended arguments
#[cfg(target_os = "macos")]
fn arguments(pid: u32) -> Option<Vec<Vec<u8>>> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: a size query, then a read into a buffer of that size
    let sized = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if sized != 0 || size < 4 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: as above, into `buf` of `size` bytes
    let read = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 || size < 4 {
        return None;
    }
    buf.truncate(size);
    let argc = usize::try_from(i32::from_ne_bytes(buf[..4].try_into().ok()?)).ok()?;
    let rest = &buf[4..];
    // past the executable's path and its padding
    let path_end = rest.iter().position(|&b| b == 0)?;
    let start = rest[path_end..].iter().position(|&b| b != 0)? + path_end;
    Some(
        rest[start..]
            .split(|&b| b == 0)
            .take(argc)
            .map(<[u8]>::to_vec)
            .collect(),
    )
}

#[cfg(not(target_os = "macos"))]
fn arguments(pid: u32) -> Option<Vec<Vec<u8>>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    // each argument ends with a NUL: no empty one after the last
    let raw = raw.strip_suffix(&[0]).unwrap_or(&raw);
    Some(raw.split(|&b| b == 0).map(<[u8]>::to_vec).collect())
}

fn spawn(spec: &Spec, log: &Path, launcher: &Path, toolbox: &Path) -> std::io::Result<std::process::Child> {
    let out = OpenOptions::new().create(true).append(true).open(log)?;
    let err = out.try_clone()?;
    let mut command = Command::new(launcher);
    command
        .arg("--declared-launch")
        .arg("--microspace")
        .arg(&spec.dir)
        .arg("--toolbox")
        .arg(toolbox);
    if let Some(sandbox) = &spec.sandbox {
        command.arg("--sandboxed").args(&sandbox.links);
    }
    command.arg("--").arg(&spec.script).args(&spec.args);
    command
        .current_dir(&spec.dir)
        .env(ENV, &spec.name)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0)
        .spawn()
}

/// wait for `child` on a thread of its own, then `done` with its exit code
fn wait_for(mut child: std::process::Child, done: impl FnOnce(Option<i32>) + Send + 'static) {
    let spawned = thread::Builder::new()
        .name("declared-wait".into())
        .spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            done(code);
        });
    if let Err(error) = spawned {
        tracing::error!("declared processes: can't wait for a child: {error}");
    }
}

#[cfg(test)]
mod tests;
