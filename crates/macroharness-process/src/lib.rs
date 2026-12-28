//! The instances behind sessions, as processes: how one is launched, the
//! lines in and out, and how it is ended. A session's instance runs in its
//! own process group, so ending it ends everything it spawned too. A
//! terminal's process runs on a PTY instead of pipes (`pty`), and speaks
//! JSON lines all the same.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

mod pty;
mod shell_link;

pub use shell_link::{LinkEvent, LinkWriter, ShellLink, SHELLS_FD_ENV};

/// how long an exited process's output is read on, once its group is killed:
/// what it wrote before it died is there at once, so only a straggler outside
/// the group holding a pipe open makes it wait this out
const READER_GRACE: Duration = Duration::from_secs(1);

/// what to run for a session
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// its working directory: the session's location, or a directory inside it
    pub dir: PathBuf,
    /// variables set on top of the harness's own environment
    pub env: Vec<(String, String)>,
    /// run it on a PTY of this size, not on pipes (a terminal's shell)
    pub pty: Option<TermSize>,
}

/// a terminal's size, in character cells
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub rows: u16,
    pub cols: u16,
}

/// a running instance, as the hub drives it
pub trait Instance: Send {
    /// write one line (no newline) to its input
    fn send(&mut self, line: String);
    /// close its input: MICA reads end-of-input, saves and exits promptly
    fn close(&mut self);
    /// end it and everything it started, at once (SIGKILL to its group)
    fn kill(&mut self);
    /// its process id, for diagnostics (none for an instance that isn't a process)
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// starts instances: processes in production, fakes in the hub's tests
pub trait Spawner: Send {
    fn spawn(&mut self, launch: Launch, events: Events) -> Result<Box<dyn Instance>, String>;

    /// spawn MICA with a shell link (`shell_link`): its end inherited, named
    /// in `MICA_SHELLS_FD`, and the harness's end back with the instance; a
    /// spawner with no links (a test's fake, say) spawns it plainly, with none
    fn spawn_linked(
        &mut self,
        launch: Launch,
        events: Events,
    ) -> Result<(Box<dyn Instance>, Option<ShellLink>), String> {
        self.spawn(launch, events).map(|instance| (instance, None))
    }
}

/// one thing an instance did
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// one line of its stdout
    Output(String),
    /// one line of its stderr
    Stderr(String),
    /// it has exited (`None`: by a signal); the last thing sent, unless a
    /// straggler outside its group holds a pipe past `READER_GRACE`
    Exited(Option<i32>),
}

/// where an instance's output goes: a sink (the hub's channel, in
/// production), tagged with the instance's session
#[derive(Clone)]
pub struct Events {
    session: String,
    sink: Arc<dyn Fn(Event) + Send + Sync>,
}

impl fmt::Debug for Events {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Events")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Events {
    /// events for `session`, each handed to `sink` (which may be called from
    /// several threads)
    pub fn new(session: impl Into<String>, sink: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self {
            session: session.into(),
            sink: Arc::new(sink),
        }
    }

    /// events for `session`, sent down `tx` as they are
    pub fn channel(session: impl Into<String>, tx: Sender<Event>) -> Self {
        Self::new(session, move |event| {
            let _ = tx.send(event);
        })
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// one line of its stdout
    pub fn line(&self, line: impl Into<String>) {
        (self.sink)(Event::Output(line.into()));
    }

    /// one line of its stderr
    pub fn stderr(&self, text: impl Into<String>) {
        (self.sink)(Event::Stderr(text.into()));
    }

    /// it has exited (`None`: by a signal); the last thing sent, unless a
    /// straggler outside the group holds a pipe past `READER_GRACE`: what it
    /// writes later comes after, and the hub drops it
    pub fn exited(&self, code: Option<i32>) {
        (self.sink)(Event::Exited(code));
    }
}

/// spawns real processes
#[derive(Debug, Default)]
pub struct ProcessSpawner;

impl Spawner for ProcessSpawner {
    fn spawn(&mut self, launch: Launch, events: Events) -> Result<Box<dyn Instance>, String> {
        match launch.pty {
            Some(size) => pty::PtyProcess::spawn(&launch, size, events)
                .map(|process| Box::new(process) as Box<dyn Instance>),
            None => Process::spawn(&launch, events, None)
                .map(|process| Box::new(process) as Box<dyn Instance>),
        }
        .map_err(|err| format!("can't run {}: {err}", launch.program))
    }

    fn spawn_linked(
        &mut self,
        launch: Launch,
        events: Events,
    ) -> Result<(Box<dyn Instance>, Option<ShellLink>), String> {
        if launch.pty.is_some() {
            return Err(format!(
                "can't run {}: a shell link is for MICA, never on a PTY",
                launch.program
            ));
        }
        let (link, theirs) =
            ShellLink::pair().map_err(|err| format!("can't make a shell link: {err}"))?;
        let process = Process::spawn(&launch, events, Some(theirs.as_raw_fd()))
            .map_err(|err| format!("can't run {}: {err}", launch.program))?;
        // MICA holds its end now: the harness's copy goes, so the link reads
        // EOF once MICA, and every toolbox it handed a copy to, have gone
        drop(theirs);
        Ok((Box::new(process) as Box<dyn Instance>, Some(link)))
    }
}

/// one child process, the leader of its own process group
struct Process {
    pid: libc::pid_t,
    input: Option<Sender<String>>,
    exited: Arc<AtomicBool>,
}

impl Process {
    /// `link`: MICA's end of a shell link, kept open across the exec in this
    /// child alone and named in `MICA_SHELLS_FD`
    fn spawn(launch: &Launch, events: Events, link: Option<RawFd>) -> std::io::Result<Self> {
        use std::os::unix::process::CommandExt;

        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .envs(launch.env.iter().map(|(key, value)| (key, value)))
            .current_dir(&launch.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(fd) = link {
            command.env(SHELLS_FD_ENV, fd.to_string());
            // SAFETY: the closure runs in the child between fork and exec,
            // and calls only fcntl, which is async-signal-safe
            unsafe {
                command.pre_exec(move || shell_link::keep_across_exec(fd));
            }
        }
        let mut child = command.spawn()?;
        let pid = child.id() as libc::pid_t;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");

        let (input, lines) = mpsc::channel::<String>();
        thread::spawn(move || {
            // a pipe write blocks while the child isn't reading: never on the hub's thread
            let mut stdin = stdin;
            for line in lines {
                if stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.write_all(b"\n"))
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });

        // each reader says it has reached EOF; the exit thread waits for both,
        // but only so long (`READER_GRACE`)
        let (read_tx, read_rx) = mpsc::channel::<()>();
        let out_events = events.clone();
        let out_done = read_tx.clone();
        thread::spawn(move || {
            read_lines(stdout, |line| out_events.line(line));
            let _ = out_done.send(());
        });
        let err_events = events.clone();
        thread::spawn(move || {
            read_lines(stderr, |line| err_events.stderr(line));
            let _ = read_tx.send(());
        });

        let exited = Arc::new(AtomicBool::new(false));
        let done = exited.clone();
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            done.store(true, Ordering::SeqCst);
            // whatever it left behind in its group goes with it, before the
            // hub hears it has exited: its session then ends fully gone
            kill_group(pid);
            // a straggler that left the group (its own session, say) and
            // still holds a pipe would keep the readers from EOF for as long
            // as it lives: the exit is told once they have had their grace,
            // or the session would wait on it for ever (a restart, which
            // starts the next MICA on the exit)
            let until = Instant::now() + READER_GRACE;
            for _ in 0..2 {
                let left = until.saturating_duration_since(Instant::now());
                if read_rx.recv_timeout(left).is_err() {
                    break;
                }
            }
            events.exited(code);
        });

        Ok(Self {
            pid,
            input: Some(input),
            exited,
        })
    }
}

impl Instance for Process {
    fn send(&mut self, line: String) {
        if let Some(input) = &self.input {
            let _ = input.send(line);
        }
    }

    fn close(&mut self) {
        // the writer thread drains what is queued, then drops the pipe
        self.input = None;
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

pub(crate) fn kill_group(pid: libc::pid_t) {
    signal_group(pid, libc::SIGKILL);
}

pub(crate) fn signal_group(pid: libc::pid_t, signal: libc::c_int) {
    // SAFETY: kill(2) with a negative pid signals that process group; the
    // group outlives its leader only while members remain, so the id cannot
    // name anyone else's group
    unsafe {
        libc::kill(-pid, signal);
    }
}

/// every line of `stream` (lossy UTF-8, without its line end) until EOF
pub fn read_lines(stream: impl Read, mut each: impl FnMut(String)) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                    buf.pop();
                }
                each(String::from_utf8_lossy(&buf).into_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn spawn_sh(script: &str) -> (Box<dyn Instance>, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            dir: std::env::temp_dir(),
            env: vec![],
            pty: None,
        };
        let instance = ProcessSpawner
            .spawn(launch, Events::channel("s1", tx))
            .unwrap();
        (instance, rx)
    }

    fn collect_until_exit(rx: &mpsc::Receiver<Event>) -> (Vec<String>, Vec<String>, Option<i32>) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            match rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the process should exit")
            {
                Event::Output(line) => out.push(line),
                Event::Stderr(text) => err.push(text),
                Event::Exited(code) => return (out, err, code),
            }
        }
    }

    #[test]
    fn lines_go_in_and_come_out_and_exit_comes_last() {
        let (mut instance, rx) =
            spawn_sh("read a; echo \"got $a\"; echo oops >&2; printf 'no newline'; exit 3");
        instance.send("hello".into());
        let (out, err, code) = collect_until_exit(&rx);
        assert_eq!(out, ["got hello", "no newline"]);
        assert_eq!(err, ["oops"]);
        assert_eq!(code, Some(3));
    }

    #[test]
    fn close_ends_a_process_that_reads_to_eof() {
        let (mut instance, rx) = spawn_sh("cat; echo bye");
        instance.send("one".into());
        instance.close();
        let (out, _, code) = collect_until_exit(&rx);
        assert_eq!(out, ["one", "bye"]);
        assert_eq!(code, Some(0));
    }

    #[test]
    fn kill_ends_the_whole_group() {
        // the child ignores its stdin closing and has a child of its own
        let (mut instance, rx) = spawn_sh("sleep 30 & echo $!; wait");
        let Event::Output(line) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else {
            panic!()
        };
        let grandchild: libc::pid_t = line.parse().unwrap();
        instance.close();
        instance.kill();
        let (_, _, code) = collect_until_exit(&rx);
        assert_eq!(code, None, "killed by a signal");
        assert!(!alive(grandchild), "the grandchild was killed too");
    }

    #[test]
    fn an_exit_takes_its_stragglers_with_it() {
        let (_instance, rx) = spawn_sh("sleep 30 & echo $!; exit 0");
        let Event::Output(line) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else {
            panic!()
        };
        let grandchild: libc::pid_t = line.parse().unwrap();
        let (_, _, code) = collect_until_exit(&rx);
        assert_eq!(code, Some(0));
        assert!(!alive(grandchild));
    }

    #[test]
    fn a_straggler_in_another_session_holding_the_pipes_does_not_hold_the_exit_back() {
        // the child leaves a process in a session of its own (so out of the
        // group the harness kills) that keeps the child's output pipes open;
        // the child exits only once it has said so (by a file), however
        // loaded the machine is
        let script = "f=straggler-$$; rm -f $f; \
            perl -MPOSIX -e '$|=1; my $ok = POSIX::setsid() > 0; \
            print $ok ? \"up\\n\" : \"denied\\n\"; \
            open F, \">\", $ARGV[0]; print F \"x\"; close F; sleep 10' $f & \
            n=0; until [ -s $f ]; do n=$((n+1)); [ $n -gt 200 ] && exit 3; sleep 0.05; done; rm -f $f; exit 0";
        let (_instance, rx) = spawn_sh(script);
        let began = Instant::now();
        let (out, _, code) = collect_until_exit(&rx);
        assert_eq!((out, code), (vec!["up".to_string()], Some(0)));
        assert!(
            began.elapsed() < Duration::from_secs(6),
            "the exit waited on the straggler: {:?}",
            began.elapsed()
        );
    }

    #[test]
    fn a_spawner_with_no_links_spawns_plainly_and_hands_back_none() {
        struct Plain;
        impl Spawner for Plain {
            fn spawn(
                &mut self,
                launch: Launch,
                events: Events,
            ) -> Result<Box<dyn Instance>, String> {
                ProcessSpawner.spawn(launch, events)
            }
        }
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo hi".into()],
            dir: std::env::temp_dir(),
            env: vec![],
            pty: None,
        };
        let (_instance, link) = Plain
            .spawn_linked(launch.clone(), Events::channel("s1", tx))
            .unwrap();
        assert!(link.is_none());
        assert_eq!(collect_until_exit(&rx).0, ["hi"]);
        let (tx, _rx) = mpsc::channel();
        let missing = Launch {
            program: "/no/such/program".into(),
            ..launch
        };
        assert!(Plain.spawn_linked(missing, Events::channel("s2", tx)).is_err());
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let (tx, _rx) = mpsc::channel();
        let launch = Launch {
            program: "/no/such/fx-microharness".into(),
            args: vec![],
            dir: std::env::temp_dir(),
            env: vec![],
            pty: None,
        };
        let err = ProcessSpawner
            .spawn(launch, Events::channel("s1", tx))
            .err()
            .unwrap();
        assert!(
            err.starts_with("can't run /no/such/fx-microharness"),
            "{err}"
        );
    }

    /// whether `pid` is still running (a zombie waiting for its reaper counts
    /// as gone: give init a moment to reap it)
    fn alive(pid: libc::pid_t) -> bool {
        for _ in 0..50 {
            // SAFETY: signal 0 only checks that the process exists
            if unsafe { libc::kill(pid, 0) } != 0 {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }
}
