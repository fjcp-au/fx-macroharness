//! A terminal's process: a shell on a pseudo-terminal, made to look like
//! any other instance, one that speaks JSON lines:
//!
//! - **Out:** whatever the shell writes to its terminal comes out as
//!   `{"type":"output","data":BASE64}` lines, one per read, so a multibyte
//!   character or an escape sequence may straddle two of them
//! - **In:** `{"type":"input","data":BASE64}` writes those bytes to the
//!   terminal (keystrokes, a paste); `{"type":"resize","rows":R,"cols":C}`
//!   sizes it (the kernel tells the foreground job with SIGWINCH). Anything
//!   else is ignored: the terminal runtime decides what may come down
//!
//! The shell leads a new session (`setsid`) with the terminal as its
//! controlling terminal, so it is also the leader of its own process group,
//! as every instance is. Closing it hangs up (SIGHUP to its group), as
//! closing a terminal window does.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

use crate::{kill_group, signal_group, Events, Instance, Launch, TermSize};

/// the most read from the terminal at once: one `output` line's worth
const CHUNK: usize = 16 * 1024;
/// how long the exit waits for the last of the output: a job the shell left
/// running in a group of its own may hold the terminal open for ever
const DRAIN: Duration = Duration::from_millis(250);

/// one shell on a PTY
pub(crate) struct PtyProcess {
    pid: libc::pid_t,
    input: Option<Sender<String>>,
    exited: Arc<AtomicBool>,
}

impl PtyProcess {
    pub(crate) fn spawn(launch: &Launch, size: TermSize, events: Events) -> io::Result<Self> {
        let (master, slave) = open(size)?;
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .envs(launch.env.iter().map(|(key, value)| (key, value)))
            .current_dir(&launch.dir)
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: between fork and exec the hook makes only async-signal-safe
        // calls (setsid, ioctl), and allocates nothing
        unsafe {
            command.pre_exec(|| {
                // a session of its own, with the terminal (its stdin) controlling it
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        // the parent's copies of the terminal's far side go, so that once the
        // shell and its jobs have all closed it, reading it ends
        drop(command);
        let pid = child.id() as libc::pid_t;
        let reader = File::from(master.try_clone()?);
        let writer = File::from(master);

        let (input, lines) = mpsc::channel::<String>();
        thread::spawn(move || {
            // a write blocks while the terminal's buffer is full: never on the hub's thread
            let mut writer = writer;
            for line in lines {
                if apply(&mut writer, &line).is_err() {
                    break;
                }
            }
        });

        let (drained, drain) = mpsc::channel::<()>();
        let out_events = events.clone();
        thread::spawn(move || {
            let mut reader = reader;
            let mut buf = vec![0; CHUNK];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => out_events.line(output_line(&buf[..n])),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    // EIO: the last holder of the far side has closed it
                    Err(_) => break,
                }
            }
            let _ = drained.send(());
        });

        let exited = Arc::new(AtomicBool::new(false));
        let done = exited.clone();
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            done.store(true, Ordering::SeqCst);
            kill_group(pid);
            let _ = drain.recv_timeout(DRAIN);
            events.exited(code);
        });

        Ok(Self {
            pid,
            input: Some(input),
            exited,
        })
    }
}

impl Instance for PtyProcess {
    fn send(&mut self, line: String) {
        if let Some(input) = &self.input {
            let _ = input.send(line);
        }
    }

    fn close(&mut self) {
        self.input = None;
        if !self.exited.load(Ordering::SeqCst) {
            // a hang-up, as when a terminal window closes: the shell hangs up its jobs and exits
            signal_group(self.pid, libc::SIGHUP);
        }
    }

    fn kill(&mut self) {
        self.input = None;
        if !self.exited.load(Ordering::SeqCst) {
            kill_group(self.pid);
        }
    }

    fn pid(&self) -> Option<u32> {
        u32::try_from(self.pid).ok()
    }
}

/// a new PTY of `size`: its controlling side and its far side, neither
/// inherited by anything spawned later
fn open(size: TermSize) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave): (RawFd, RawFd) = (-1, -1);
    let mut size = winsize(size);
    // SAFETY: openpty writes the two descriptors it opens; it is given no
    // name buffer and no terminal settings (the defaults suit a shell)
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if opened == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors were just opened, and nothing else owns them
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [&master, &slave] {
        // SAFETY: F_SETFD on a descriptor this function owns
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((master, slave))
}

fn winsize(size: TermSize) -> libc::winsize {
    libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// one line down to the terminal: bytes to write, or a size to take
fn apply(master: &mut File, line: &str) -> io::Result<()> {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Ok(());
    };
    match request.get("type").and_then(Value::as_str) {
        Some("input") => {
            let data = request.get("data").and_then(Value::as_str).unwrap_or("");
            if let Ok(bytes) = STANDARD.decode(data) {
                master.write_all(&bytes)?;
                master.flush()?;
            }
        }
        Some("resize") => {
            let dimension = |key| {
                request
                    .get(key)
                    .and_then(Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|n| *n > 0)
            };
            if let (Some(rows), Some(cols)) = (dimension("rows"), dimension("cols")) {
                let size = winsize(TermSize { rows, cols });
                // SAFETY: TIOCSWINSZ reads one winsize from the pointer
                unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
            }
        }
        _ => {}
    }
    Ok(())
}

/// the line some output from the terminal becomes
pub(crate) fn output_line(bytes: &[u8]) -> String {
    json!({"type":"output","data":STANDARD.encode(bytes)}).to_string()
}

#[cfg(test)]
mod tests;
