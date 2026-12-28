//! `--listen --detach`: start the headless harness for a root unless one
//! runs, and hand back its state line.
//!
//! - **Idempotent:** a harness that holds the root's lock is returned as it
//!   is; nothing starts
//! - **How it starts:** this program again, with the same arguments but
//!   `--detach`, in a session of its own (`setsid`), no stdin, no stdout, and
//!   its stderr appended to the log (never `fork` in a threaded process);
//!   its stdout is the state line, with the token, so it is not the log's
//! - **How it is waited for:** until the state file says the child's own pid,
//!   which is a stale file's never
//! - **A child that dies first** (or loses the race to a second `--detach`,
//!   which then returns that one): the log's lines since this start are the error
//! - **The log** is `<key>.log` beside the state file, appended; one over
//!   [`LOG_LIMIT`] at a start is kept as `<key>.log.1` (one old copy), and a new
//!   one begun

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::{ensure_dir, read_state, status_in, Paths, Running, STATE_WAIT};
use crate::hub::Settings;

/// the size past which a log is moved aside at a start
pub const LOG_LIMIT: u64 = 1024 * 1024;
/// how long a started harness has to write its state
pub const START_WAIT: Duration = Duration::from_secs(10);
/// how many of the log's last lines an error shows
const TAIL_LINES: usize = 20;
/// the exit code of a harness that finds another holding the root
pub const HELD_CODE: i32 = 3;

/// the harness running for `settings`'s root, started now by `exe` with
/// `args` (the arguments of this run, `--detach` already left out) if none ran
pub fn detach(settings: &Settings, exe: &Path, args: &[OsString]) -> Result<Running, String> {
    detach_in(&Paths::of(settings), exe, args, START_WAIT)
}

pub(super) fn detach_in(
    paths: &Paths,
    exe: &Path,
    args: &[OsString],
    wait: Duration,
) -> Result<Running, String> {
    if let Some(running) = status_in(paths, STATE_WAIT)? {
        return Ok(running);
    }
    ensure_dir(&paths.dir).map_err(|err| format!("{}: {err}", paths.dir.display()))?;
    let (log, from) =
        open_log(&paths.log).map_err(|err| format!("{}: {err}", paths.log.display()))?;
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    // SAFETY: setsid is async-signal-safe, and is all the child does before exec
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("can't start {}: {err}", exe.display()))?;
    let pid = child.id();
    let until = Instant::now() + wait;
    loop {
        if let Some(status) = child.try_wait().map_err(|err| err.to_string())? {
            // a second `--detach` that won the race: its harness is the answer
            if status.code() == Some(HELD_CODE) {
                if let Some(running) = status_in(paths, STATE_WAIT)? {
                    return Ok(running);
                }
            }
            return Err(format!(
                "the harness ended at its start ({}): {}",
                describe(status),
                tail(&paths.log, from)
            ));
        }
        if let Some(running) = read_state(paths).filter(|running| running.pid == pid) {
            return Ok(running);
        }
        if Instant::now() >= until {
            return Err(format!(
                "pid {pid} has not written {} in {} seconds; it may still be starting (run this again to find it), and its log is {}",
                paths.state.display(),
                wait.as_secs(),
                paths.log.display()
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn describe(status: std::process::ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "no status".into(),
    }
}

/// the log, opened for appending (`0600`), a full one moved aside first; and
/// where this run's lines begin in it
pub(super) fn open_log(path: &Path) -> io::Result<(File, u64)> {
    if fs::metadata(path).is_ok_and(|meta| meta.len() > LOG_LIMIT) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        fs::rename(path, PathBuf::from(old))?;
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let from = log.metadata()?.len();
    Ok((log, from))
}

/// the last lines of the log from `from` on, as one text
pub(super) fn tail(path: &Path, from: u64) -> String {
    let text = (|| {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(from))?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok::<_, io::Error>(text)
    })()
    .unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let lines = &lines[lines.len().saturating_sub(TAIL_LINES)..];
    if lines.is_empty() {
        format!("it said nothing; its log is {}", path.display())
    } else {
        lines.join("\n")
    }
}
