//! The headless harness: one macrospace's sessions with no macroscope window
//! and no stdio client, served over HTTP on loopback alone, for a client
//! reaching it through an `ssh -L` tunnel (docs/headless-harness-design.md).
//!
//! - **One per macrospace root:** it holds an exclusive `flock` on
//!   `<key>.lock` for its life, which the system releases when it dies; so
//!   a state file with no lock held on it is stale, and a recycled pid
//!   can't fool anyone
//! - **The state file** `<key>.json` says where it listens and with what
//!   token; it is written (`0600`, in a `0700` directory) once the listener
//!   is bound, and removed on a clean exit
//! - **Its own directory** `macroharness/headless/` holds only these files,
//!   so a sandbox can deny it without denying the harness's shared files
//!   (the rest stay in `macroharness/`); a harness that an
//!   older binary started there is still found, refused and stopped (`Old`)
//! - **The token** is made here, from the system's entropy, at each start
//! - **It ends** on SIGTERM or SIGINT (`--stop` sends the first), or when it
//!   has had nothing to serve for `Settings::idle_exit`
//! - **`--detach`** starts one in the background, if none runs (`detach`)

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::hub::{Hub, Settings};
use crate::net::{Bind, Sharing};
use macroharness_process::Spawner;
use macroharness_wire::wire::PROTOCOL;

/// what a state file says it is
pub const FORMAT: &str = "fx-macroharness-listen";
/// the state file's version: a field is added, never changed
pub const STATE_VERSION: u64 = 1;
/// the harness's directory, under the state dir
pub const DIR: &str = "macroharness";
/// the directory, under `DIR`, that holds a headless harness's files alone
pub const SUBDIR: &str = "headless";
/// how long `status` waits for a harness that holds the lock to write its state
const STATE_WAIT: Duration = Duration::from_secs(5);
/// how much longer than its stop timeout `stop` waits for the harness to go
const STOP_EXTRA: Duration = Duration::from_secs(10);
/// how long taking the lock keeps trying while a status probe holds it
const LOCK_TRIES: Duration = Duration::from_millis(300);

/// where one macrospace root's headless harness keeps its files
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    pub state: PathBuf,
    pub lock: PathBuf,
    /// where a detached harness's stderr goes (`detach`)
    pub log: PathBuf,
    /// where a harness of 1.151.0 or before kept its files
    pub old: Old,
}

/// the state and lock of a harness an older binary started, in `DIR` itself
#[derive(Debug, Clone)]
pub struct Old {
    pub state: PathBuf,
    pub lock: PathBuf,
}

impl Paths {
    /// the files for `root`, under `state_dir` (MICA's: `Settings::state_dir`)
    pub fn new(state_dir: &Path, root: &Path) -> Self {
        let shared = state_dir.join(DIR);
        let dir = shared.join(SUBDIR);
        let key = key(root);
        Self {
            state: dir.join(format!("{key}.json")),
            lock: dir.join(format!("{key}.lock")),
            log: dir.join(format!("{key}.log")),
            old: Old {
                state: shared.join(format!("{key}.json")),
                lock: shared.join(format!("{key}.lock")),
            },
            dir,
        }
    }

    pub fn of(settings: &Settings) -> Self {
        Self::new(&settings.state_dir, &settings.root)
    }
}

/// a file-name-safe key for a root (`microspaces::root_key`)
pub fn key(root: &Path) -> String {
    macroharness_spaces::microspaces::root_key(root)
}

/// a harness that runs, as its state file says
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub root: String,
    /// seconds since the Unix epoch
    pub started: u64,
    pub harness: String,
    pub protocol: u32,
    pub host: Option<Value>,
}

impl Running {
    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "format": FORMAT,
            "version": STATE_VERSION,
            "pid": self.pid,
            "port": self.port,
            "token": self.token,
            "root": self.root,
            "started": self.started,
            "harness": self.harness,
            "protocol": self.protocol,
        });
        if let Some(host) = &self.host {
            value["host"] = host.clone();
        }
        value
    }

    /// the one line printed, and kept in the state file
    pub fn to_line(&self) -> String {
        self.to_value().to_string()
    }

    /// a state file's text; none when it isn't one (a field it doesn't know is skipped)
    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        if value.get("format")?.as_str()? != FORMAT || value.get("version")?.as_u64()? == 0 {
            return None;
        }
        Some(Self {
            pid: u32::try_from(value.get("pid")?.as_u64()?).ok()?,
            port: u16::try_from(value.get("port")?.as_u64()?).ok()?,
            token: value.get("token")?.as_str()?.to_owned(),
            root: value.get("root")?.as_str()?.to_owned(),
            started: value.get("started")?.as_u64()?,
            harness: value.get("harness")?.as_str()?.to_owned(),
            protocol: u32::try_from(value.get("protocol")?.as_u64()?).ok()?,
            host: value.get("host").cloned(),
        })
    }
}

/// why a headless harness doesn't run
#[derive(Debug)]
pub enum Error {
    /// another one holds this root, and says who it is (when its state is there)
    Held(Option<Box<Running>>),
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Held(Some(running)) => write!(f, "{}", held_message(running)),
            Error::Held(None) => write!(f, "a headless harness already serves this macrospace"),
            Error::Failed(message) => write!(f, "{message}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Failed(err.to_string())
    }
}

fn held_message(running: &Running) -> String {
    format!(
        "a headless harness already serves {}: pid {} on port {} (fx-macroharness --stop --root {} stops it)",
        running.root, running.pid, running.port, running.root
    )
}

/// the directory, made (or made private) with mode `0700`
fn ensure_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// the lock of one root's harness, held until dropped
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

impl Lock {
    /// take the lock, creating its file (`0600`); `Ok(None)` when another holds it
    fn acquire(path: &Path) -> io::Result<Option<Lock>> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path)?;
        // a status probe holds it for an instant: try again briefly
        let until = Instant::now() + LOCK_TRIES;
        loop {
            match flock(&file, libc::LOCK_EX) {
                Ok(true) => return Ok(Some(Lock { _file: file })),
                Ok(false) if Instant::now() < until => thread::sleep(Duration::from_millis(20)),
                Ok(false) => return Ok(None),
                Err(err) => return Err(err),
            }
        }
    }
}

/// `flock` without waiting: whether it was taken
fn flock(file: &File, operation: libc::c_int) -> io::Result<bool> {
    // SAFETY: flock on a descriptor this function's caller owns
    if unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(err)
    }
}

/// whether a harness holds the lock (never creates the file)
pub fn is_held(lock: &Path) -> io::Result<bool> {
    let file = match File::open(lock) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    // a shared lock, taken and dropped: it fails only against the harness's exclusive one
    Ok(!flock(&file, libc::LOCK_SH)?)
}

/// the state file as it stands: none when it isn't there or isn't a state
pub fn read_state(paths: &Paths) -> Option<Running> {
    read_state_at(&paths.state)
}

fn read_state_at(state: &Path) -> Option<Running> {
    Running::parse(&fs::read_to_string(state).ok()?)
}

/// the state, to a temp file and renamed over, so a reader never sees half of it
fn write_state(paths: &Paths, running: &Running) -> io::Result<()> {
    let temp = paths.state.with_extension("json.tmp");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    writeln!(file, "{}", running.to_line())?;
    file.sync_all()?;
    fs::rename(&temp, &paths.state)
}

/// 32 bytes of the system's entropy, as 64 hex digits
fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// the harness running for `settings`'s root: none when no one holds its
/// lock; a harness that holds it but hasn't yet written its state is waited
/// for, a few seconds
pub fn status(settings: &Settings) -> Result<Option<Running>, String> {
    status_in(&Paths::of(settings), STATE_WAIT)
}

/// the harness in its own directory, else one an older binary started
fn status_in(paths: &Paths, wait: Duration) -> Result<Option<Running>, String> {
    match status_at(&paths.lock, &paths.state, wait)? {
        Some(running) => Ok(Some(running)),
        None => status_at(&paths.old.lock, &paths.old.state, wait),
    }
}

fn status_at(lock: &Path, state: &Path, wait: Duration) -> Result<Option<Running>, String> {
    let until = Instant::now() + wait;
    loop {
        if !is_held(lock).map_err(|err| format!("{}: {err}", lock.display()))? {
            return Ok(None);
        }
        if let Some(running) = read_state_at(state) {
            return Ok(Some(running));
        }
        if Instant::now() >= until {
            return Err(format!(
                "a harness holds {} but has written no state to {}",
                lock.display(),
                state.display()
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// `Err` with the reason when a headless harness holds this root, for the
/// stdio harness to refuse with
pub fn refuse_if_held(settings: &Settings) -> Result<(), String> {
    match status(settings)? {
        None => Ok(()),
        Some(running) => Err(held_message(&running)),
    }
}

/// stop the harness running for `settings`'s root, and wait for it to be
/// gone; `Ok(false)` when none ran
pub fn stop(settings: &Settings) -> Result<bool, String> {
    let paths = Paths::of(settings);
    let Some(running) = status_in(&paths, STATE_WAIT)? else {
        return Ok(false);
    };
    let pid = i32::try_from(running.pid).map_err(|_| format!("a pid of {}", running.pid))?;
    // SAFETY: kill on a pid the harness itself wrote
    if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            return Err(format!("can't stop pid {}: {err}", running.pid));
        }
    }
    let wait = settings.stop_timeout + STOP_EXTRA;
    let until = Instant::now() + wait;
    while Instant::now() < until {
        // it is in one place or the other: gone when it holds neither lock
        let held = is_held(&paths.lock).map_err(|err| err.to_string())?
            || is_held(&paths.old.lock).map_err(|err| err.to_string())?;
        if !held {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "pid {} is still running, {} seconds after SIGTERM",
        running.pid,
        wait.as_secs()
    ))
}

/// serve headless until SIGTERM or SIGINT: the listener on loopback (on
/// `port`, or a free one), the harness's own token, the state file and the
/// lock; `ready` is told the state once it is written (to print it)
pub fn serve(
    settings: Settings,
    spawner: Box<dyn Spawner>,
    port: Option<u16>,
    ready: impl FnOnce(&Running),
) -> Result<(), Error> {
    let paths = Paths::of(&settings);
    ensure_dir(&paths.dir)?;
    let Some(lock) = Lock::acquire(&paths.lock)? else {
        return Err(Error::Held(read_state(&paths).map(Box::new)));
    };
    // one an older binary started holds the root from the old place
    if is_held(&paths.old.lock)? {
        return Err(Error::Held(read_state_at(&paths.old.state).map(Box::new)));
    }
    // what is there is a dead harness's
    let _ = fs::remove_file(&paths.state);
    let token = new_token()?;
    let root = settings.root.display().to_string();
    let host = settings
        .host
        .as_ref()
        .and_then(|host| serde_json::to_value(host).ok());

    let (hub, handle) = Hub::new(settings, spawner);
    let mut sharing = Sharing::new(handle.clone());
    let port = sharing
        .listen(Bind::Loopback, port, &token)
        .map_err(Error::Failed)?;
    let running = Running {
        pid: std::process::id(),
        port,
        token,
        root,
        started: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs()),
        harness: env!("CARGO_PKG_VERSION").into(),
        protocol: PROTOCOL,
        host,
    };
    // the handlers go in before anyone can learn the pid, so a signal sent
    // the moment the state is out ends it cleanly, never by the default action
    let on_signal = handle.clone();
    on_stop_signal(move || on_signal.shutdown())?;
    write_state(&paths, &running)?;
    ready(&running);

    hub.with_network(Box::new(sharing)).run();
    let _ = fs::remove_file(&paths.state);
    drop(lock);
    Ok(())
}

/// the write end of the pipe the signal handler wakes `on_stop_signal`'s thread by
static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(_signal: libc::c_int) {
    let fd = WAKE.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: write is async-signal-safe, on a pipe this process keeps open
        unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
    }
}

/// run `then` (once, on its own thread) when SIGTERM or SIGINT comes; the
/// handlers, unlike a blocked mask, are reset in the programs the harness
/// starts, so it changes nothing for them
pub fn on_stop_signal(then: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: pipe fills the two descriptors
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    WAKE.store(fds[1], Ordering::Relaxed);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: a zeroed sigaction is valid; the handler is async-signal-safe
        let rc = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut())
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: fds[0] is the pipe's read end, owned from here on
    let mut reader = unsafe { File::from_raw_fd(fds[0]) };
    thread::spawn(move || {
        let mut byte = [0u8; 1];
        loop {
            match reader.read(&mut byte) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        then();
    });
    Ok(())
}

mod detach;
pub use detach::{detach, LOG_LIMIT};

#[cfg(test)]
mod tests;
