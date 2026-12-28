//! The shell link (122005; mitp's `docs/agent-shells.md`): a socket pair the
//! harness makes when it spawns MICA, never a path on disk. MICA inherits its
//! end as a file descriptor named in `MICA_SHELLS_FD`, and hands a copy to its
//! toolbox, which holds the agent's shells; the harness keeps the other end,
//! to relay the shells to the apps.
//!
//! - **Only MICA inherits it:** both ends are close-on-exec, and MICA's end
//!   loses that flag in MICA's own child alone, between its fork and its exec
//! - **It dies with MICA:** the harness drops its copy of MICA's end once
//!   MICA is spawned, so the harness's end reads EOF when MICA and its
//!   toolbox have both gone
//! - **A narrow race:** macOS has no `SOCK_CLOEXEC`, so std sets the flag
//!   just after `socketpair`; a child another thread forks in that instant
//!   could inherit an end; the hub's thread makes the pair, so only a child
//!   spawned on another thread could

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;

/// the variable naming MICA's end of the link, as a file descriptor number:
/// mitp's `shell_link::SHELLS_FD_ENV` (v8.11.0), kept here until the
/// workspace moves to that tag
pub const SHELLS_FD_ENV: &str = "MICA_SHELLS_FD";

/// the harness's end of an agent's shell link
#[derive(Debug)]
pub struct ShellLink {
    stream: UnixStream,
}

impl ShellLink {
    /// a new link: the harness's end, and MICA's, numbered 3 or above (so
    /// the child's stdin, stdout and stderr can't land on it)
    pub fn pair() -> io::Result<(Self, OwnedFd)> {
        let (ours, theirs) = UnixStream::pair()?;
        let theirs = above_stdio(OwnedFd::from(theirs))?;
        Ok((Self { stream: ours }, theirs))
    }

    /// the stream, to read the toolbox's frames and write the apps' down
    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    pub fn into_stream(self) -> UnixStream {
        self.stream
    }

    /// relay the link on threads of its own: each line the toolbox sends goes
    /// to `sink` as it comes (empty lines skipped), then `Closed` once at EOF
    /// or a read error; the writer it returns sends lines down, never
    /// blocking its caller
    pub fn relay(self, sink: impl Fn(LinkEvent) + Send + 'static) -> io::Result<LinkWriter> {
        let reader = self.stream.try_clone()?;
        let mut writer = self.stream.try_clone()?;
        std::thread::Builder::new()
            .name("shell-link-read".into())
            .spawn(move || read_lines(reader, sink))?;
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("shell-link-write".into())
            .spawn(move || {
                for line in rx {
                    let mut bytes = line.into_bytes();
                    bytes.push(b'\n');
                    if writer.write_all(&bytes).is_err() {
                        return;
                    }
                }
            })?;
        Ok(LinkWriter {
            tx: Some(tx),
            stream: self.stream,
        })
    }
}

/// what the relay hears from the toolbox
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    /// one frame, a JSON line without its newline
    Line(String),
    /// the link has closed: MICA and its toolbox have gone
    Closed,
}

/// the longest frame the relay takes from the toolbox, its newline aside;
/// a longer one is skipped whole, so a toolbox gone wrong can't grow the
/// harness's memory without end (a shell's output comes in chunks far
/// smaller)
pub const FRAME_MAX: usize = 1024 * 1024;

fn read_lines(stream: impl Read, sink: impl Fn(LinkEvent)) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let room = FRAME_MAX as u64 + 1;
        match reader.by_ref().take(room).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) if buf.len() > FRAME_MAX && buf.last() != Some(&b'\n') => {
                tracing::warn!("the agent's toolbox sent a shell frame over {FRAME_MAX} bytes: skipped");
                match reader.skip_until(b'\n') {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\n', '\r']);
                if !line.trim().is_empty() {
                    sink(LinkEvent::Line(line.to_owned()));
                }
            }
        }
    }
    sink(LinkEvent::Closed);
}

/// the harness's end of a relayed link, to send the apps' frames down;
/// dropping it shuts the link, so MICA's end reads EOF and the relay's
/// reader ends
#[derive(Debug)]
pub struct LinkWriter {
    tx: Option<mpsc::Sender<String>>,
    stream: UnixStream,
}

impl LinkWriter {
    /// send one frame down (a JSON line, without its newline); a link
    /// already closed drops it
    pub fn send(&self, line: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(line);
        }
    }
}

impl Drop for LinkWriter {
    fn drop(&mut self) {
        self.tx.take();
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// `fd`, or a close-on-exec copy of it numbered 3 or above when it is one of
/// 0, 1 and 2 (only when the harness itself runs with one of them closed)
fn above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    if fd.as_raw_fd() > 2 {
        return Ok(fd);
    }
    // SAFETY: F_DUPFD_CLOEXEC on an open descriptor returns a new one, which
    // nothing else owns
    let copy = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `copy` is a fresh descriptor, owned from here on
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

/// in the child, between its fork and its exec: let `fd` survive the exec
/// (async-signal-safe: `fcntl` only)
pub(crate) fn keep_across_exec(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl on a descriptor number only reads and sets its flags
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
