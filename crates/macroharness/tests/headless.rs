//! The headless harness (`--listen`, `--status`, `--stop`), run as a real
//! process on a scratch macrospace root and a scratch state directory.
//!
//! A headless harness listens on TCP, which MICA's sandbox refuses, so
//! the tests that start one run outside the sandbox (`outside_` names, the
//! nextest profile `outside`); the flag checks run inside it.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use microprotocol_sandbox::config_tiers::{CONFIG_VERSION, MACROSPACE_FORMAT, MICROSPACE_FORMAT};
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(15);

/// the harness under test: the fixture's user-level config (no automatic
/// archive or sweep, which would run the installed MICA), and its state in
/// `state`
fn harness(state: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fx-macroharness"));
    command.env(
        "XDG_CONFIG_HOME",
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/user-config"),
    );
    command.env("XDG_STATE_HOME", state);
    // FXMacroscope starts the harness with no `MICA_MICROSPACE_ROOT`; a test run from an agent's shell inherits one,
    // which hides a root that is never frozen (122609)
    command.env_remove("MICA_MICROSPACE_ROOT");
    command.env_remove("MICA_MICROSPACE_DOTDIR");
    command.stdin(Stdio::null());
    command
}

/// a headless harness that runs, and what it said when it was ready
struct Listening {
    child: Child,
    state: Value,
}

impl Listening {
    /// start one
    fn start(state: &Path, root: &Path, extra: &[&str]) -> Self {
        Self::start_with(state, root, extra, &[])
    }

    /// start one with these environment variables set over the fixture's
    fn start_with(state: &Path, root: &Path, extra: &[&str], env: &[(&str, &Path)]) -> Self {
        let mut command = harness(state);
        command.envs(env.iter().copied());
        let mut child = command
            .arg("--listen")
            .arg("--root")
            .arg(root)
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // read both in threads, stderr from the start: a harness that never
        // says it is ready fails the test with what it said, never hangs it;
        // and one never stops on a log line to a full stderr pipe (under
        // pipe-memory pressure macOS gives a new pipe 512 bytes, which the
        // first lines fill)
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let said = reading(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            line
        });
        let err = reading(move || {
            let mut err = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut err);
            err
        });
        let said = said.recv_timeout(WAIT).unwrap_or_default();
        if said.is_empty() {
            let _ = child.kill();
            let _ = child.wait();
            let err = err
                .recv_timeout(WAIT)
                .unwrap_or_else(|_| "(its stderr stayed open)".into());
            panic!("no state line within {WAIT:?}: {err}");
        }
        let line = said;
        let state = serde_json::from_str(&line).unwrap();
        Self { child, state }
    }

    fn port(&self) -> u16 {
        u16::try_from(self.state["port"].as_u64().unwrap()).unwrap()
    }

    fn token(&self) -> &str {
        self.state["token"].as_str().unwrap()
    }

    fn pid(&self) -> i32 {
        i32::try_from(self.state["pid"].as_u64().unwrap()).unwrap()
    }

    /// the harness's end, within `WAIT`
    fn ended(&mut self) -> std::process::ExitStatus {
        let until = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < until, "the harness is still running");
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// `read`, run in a thread from now on; its answer comes on the receiver
fn reading(read: impl FnOnce() -> String + Send + 'static) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read());
    });
    rx
}

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// the status line of a GET /v1/stream with this token
fn stream_status(port: u16, token: &str) -> u16 {
    let mut conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    conn.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        conn,
        "GET /v1/stream HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {token}\r\n\r\n"
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).unwrap();
    line[9..12].parse().unwrap()
}

fn run(state: &Path, args: &[&str]) -> Output {
    harness(state).args(args).output().unwrap()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// the headless harness's own directory under `state`
fn headless_dir(state: &Path) -> PathBuf {
    state.join("fx-agents").join("macroharness").join("headless")
}

/// the state file under `state`: the one `.json` in the headless directory
fn state_file(state: &Path) -> Option<PathBuf> {
    std::fs::read_dir(headless_dir(state))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
}

#[test]
fn outside_it_listens_on_loopback_with_a_token_of_its_own_and_stops_on_request() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut headless = Listening::start(state.path(), &root, &[]);

    let said = &headless.state;
    assert_eq!(said["format"], "fx-macroharness-listen");
    assert_eq!(said["root"], root.display().to_string());
    assert_eq!(said["harness"], env!("CARGO_PKG_VERSION"));
    assert_eq!(said["protocol"], 1);
    assert_eq!(headless.token().len(), 64);
    assert_eq!(headless.pid(), i32::try_from(headless.child.id()).unwrap());

    // on loopback, and only the token gets in
    assert_eq!(stream_status(headless.port(), "wrong"), 401);
    assert_eq!(stream_status(headless.port(), headless.token()), 200);

    // the state file says the same, privately
    let file = state_file(state.path()).expect("a state file");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let dir = file.parent().unwrap();
    assert_eq!(dir, headless_dir(state.path()));
    assert_eq!(
        std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    // nothing of the harness's shared files in it: its own state and lock alone
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
        assert!(["json", "lock"].contains(&ext), "{}", path.display());
    }
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(&kept, &headless.state);

    // --status prints that line
    let status = run(
        state.path(),
        &["--status", "--root", root.to_str().unwrap()],
    );
    assert_eq!(code(&status), 0, "{}", text(&status.stderr));
    let printed: Value = serde_json::from_str(&text(&status.stdout)).unwrap();
    assert_eq!(printed, headless.state);

    // a second one for the root is refused, naming the first
    let second = run(
        state.path(),
        &["--listen", "--root", root.to_str().unwrap()],
    );
    assert_eq!(code(&second), 3);
    assert!(second.stdout.is_empty());
    let message = text(&second.stderr);
    assert!(
        message.contains(&format!("pid {}", headless.pid())),
        "{message}"
    );
    assert!(
        message.contains(&format!("port {}", headless.port())),
        "{message}"
    );

    // and so is a stdio harness
    let stdio = run(state.path(), &["--root", root.to_str().unwrap()]);
    assert_eq!(code(&stdio), 3);
    assert!(text(&stdio.stderr).contains(&format!("pid {}", headless.pid())));

    // --stop ends it, cleanly, with its state gone
    let stop = run(state.path(), &["--stop", "--root", root.to_str().unwrap()]);
    assert_eq!(code(&stop), 0, "{}", text(&stop.stderr));
    assert!(headless.ended().success());
    assert!(state_file(state.path()).is_none());
    assert!(std::net::TcpStream::connect(("127.0.0.1", headless.port())).is_err());

    // nothing runs now
    let status = run(
        state.path(),
        &["--status", "--root", root.to_str().unwrap()],
    );
    assert_eq!(code(&status), 1);
    assert!(status.stdout.is_empty());
    assert!(text(&status.stderr).contains("no headless harness"));
    let stop = run(state.path(), &["--stop", "--root", root.to_str().unwrap()]);
    assert_eq!(code(&stop), 1);
}

#[test]
fn outside_sigint_and_sigterm_end_it_and_each_start_has_a_new_token() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut first = Listening::start(state.path(), root.path(), &[]);
    // SAFETY: a signal to the harness this test started
    assert_eq!(unsafe { libc::kill(first.pid(), libc::SIGINT) }, 0);
    assert!(first.ended().success());
    assert!(state_file(state.path()).is_none());

    let mut second = Listening::start(state.path(), root.path(), &[]);
    assert_ne!(first.token(), second.token());
    // SAFETY: as above
    assert_eq!(unsafe { libc::kill(second.pid(), libc::SIGTERM) }, 0);
    assert!(second.ended().success());
}

#[test]
fn outside_it_listens_on_the_port_asked_for() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    // a free port, found by asking for any
    let port = {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let headless = Listening::start(state.path(), root.path(), &["--port", &port.to_string()]);
    assert_eq!(headless.port(), port);
}

#[test]
fn outside_a_state_with_no_harness_behind_it_is_stale() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut first = Listening::start(state.path(), root.path(), &[]);
    // killed, not stopped: it leaves its state file behind
    // SAFETY: a signal to the harness this test started
    assert_eq!(unsafe { libc::kill(first.pid(), libc::SIGKILL) }, 0);
    first.ended();
    assert!(state_file(state.path()).is_some());

    let root_arg = root.path().to_str().unwrap();
    let status = run(state.path(), &["--status", "--root", root_arg]);
    assert_eq!(code(&status), 1, "the lock went with the process");
    // and a new one takes over
    let next = Listening::start(state.path(), root.path(), &[]);
    assert_ne!(next.token(), first.token());
}

#[test]
fn the_flags_are_checked() {
    let state = tempfile::tempdir().unwrap();
    for args in [
        &["--port", "80"][..],
        &["--listen", "--port", "x"],
        &["--listen", "--port", "70000"],
        &["--listen", "--anonymous"],
        &["--status", "--anonymous"],
        &["--listen", "--status"],
        &["--stop", "--check-data"],
    ] {
        let output = run(state.path(), args);
        assert_eq!(code(&output), 2, "{args:?}: {}", text(&output.stderr));
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    let help = run(state.path(), &["--help"]);
    for flag in ["--listen", "--port", "--status", "--stop"] {
        assert!(text(&help.stdout).contains(flag), "{flag}");
    }
}

/// stops a detached harness at the end of a test, however it ends
struct Stopper<'a> {
    state: &'a Path,
    root: &'a Path,
}

impl Drop for Stopper<'_> {
    fn drop(&mut self) {
        let _ = run(
            self.state,
            &["--stop", "--root", self.root.to_str().unwrap()],
        );
    }
}

/// `--listen --detach` for `root`
fn detach(state: &Path, root: &Path, extra: &[&str]) -> (Output, Value) {
    let output = harness(state)
        .args(["--listen", "--detach", "--root"])
        .arg(root)
        .args(extra)
        .output()
        .unwrap();
    assert_eq!(code(&output), 0, "{}", text(&output.stderr));
    let line: Value = serde_json::from_str(&text(&output.stdout)).unwrap();
    (output, line)
}

/// whether a process is there
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn outside_detach_starts_one_in_the_background_and_a_second_call_finds_it() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let _stopper = Stopper {
        state: state.path(),
        root: &root,
    };
    let (first, line) = detach(state.path(), &root, &["--idle-exit", "300"]);
    assert_eq!(line["format"], "fx-macroharness-listen");
    assert_eq!(line["root"], root.display().to_string());
    let pid = i32::try_from(line["pid"].as_u64().unwrap()).unwrap();
    assert!(alive(pid));
    assert_ne!(pid, i32::try_from(std::process::id()).unwrap());
    let port = u16::try_from(line["port"].as_u64().unwrap()).unwrap();
    let token = line["token"].as_str().unwrap();
    assert_eq!(stream_status(port, token), 200);

    // the same line again, and nothing new started
    let (second, again) = detach(state.path(), &root, &["--idle-exit", "300"]);
    assert_eq!(again, line);
    assert_eq!(second.stdout, first.stdout);

    // the log (`<key>.log`, beside `<key>.json` in the headless directory;
    // not the harness's shared files, in the directory above) is private,
    // and has no token
    let log = state_file(state.path()).unwrap().with_extension("log");
    assert!(log.is_file(), "a log at {}", log.display());
    assert_eq!(
        std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!std::fs::read_to_string(&log).unwrap().contains(token));

    // --status and --stop find it as they do any harness
    let status = run(
        state.path(),
        &["--status", "--root", root.to_str().unwrap()],
    );
    assert_eq!(code(&status), 0, "{}", text(&status.stderr));
    assert_eq!(text(&status.stdout), text(&first.stdout));
    let stop = run(state.path(), &["--stop", "--root", root.to_str().unwrap()]);
    assert_eq!(code(&stop), 0, "{}", text(&stop.stderr));
    assert!(state_file(state.path()).is_none());
    let until = Instant::now() + WAIT;
    while alive(pid) {
        assert!(Instant::now() < until, "the harness is still there");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn outside_a_detached_harness_with_nothing_to_serve_ends_after_its_idle_time() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let _stopper = Stopper {
        state: state.path(),
        root: &root,
    };
    let (_, line) = detach(state.path(), &root, &["--idle-exit", "1"]);
    let pid = i32::try_from(line["pid"].as_u64().unwrap()).unwrap();
    let until = Instant::now() + WAIT;
    while alive(pid) {
        assert!(Instant::now() < until, "the harness never ended by itself");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(state_file(state.path()).is_none());
    let status = run(
        state.path(),
        &["--status", "--root", root.to_str().unwrap()],
    );
    assert_eq!(code(&status), 1);
}

#[test]
fn outside_a_harness_that_cant_start_is_an_error_with_what_it_said() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    // a port that is taken
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let output = harness(state.path())
        .args(["--listen", "--detach", "--port", &port, "--root"])
        .arg(root.path())
        .output()
        .unwrap();
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty());
    let message = text(&output.stderr);
    assert!(
        message.contains("the harness ended at its start"),
        "{message}"
    );
    assert!(message.contains("exit"), "{message}");
}

#[test]
fn detach_and_idle_exit_are_checked() {
    let state = tempfile::tempdir().unwrap();
    for args in [
        &["--detach"][..],
        &["--idle-exit", "60"],
        &["--listen", "--idle-exit", "x"],
        &["--listen", "--idle-exit", "-1"],
        &["--listen", "--idle-exit"],
        &["--status", "--detach"],
        &["--stop", "--idle-exit", "60"],
    ] {
        let output = run(state.path(), args);
        assert_eq!(code(&output), 2, "{args:?}: {}", text(&output.stderr));
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    let help = run(state.path(), &["--help"]);
    for flag in ["--detach", "--idle-exit"] {
        assert!(text(&help.stdout).contains(flag), "{flag}");
    }
}

/// the header every config file starts with, from the pinned crate's own constants, so a pin move changes the
/// fixture (122619)
fn config_header(format: &str) -> String {
    format!("format = \"{format}\"\nversion = {CONFIG_VERSION}\n")
}

/// 122609: 1.235.2's hub panicked at its start on any macrospace that held a
/// microspace: reading the microspace's config chain (as the first listing and
/// the declared processes' start do) needs a frozen microspace root, which only
/// `--declared-launch` froze. No other start test serves a microspace with a
/// config, so none saw it
#[test]
fn outside_a_hub_serving_a_microspace_with_a_config_stays_up_through_its_first_listing() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    // the current schema: a microspace config with a `[level]` table, in a
    // macrospace, with no declared process needing a script
    // the launch it copies: FXMacroscope's `exec fx-macroharness --root "$1"`
    // (fx-macroscope `Sources/MacsModel/LaunchCommand.swift:169`), here as `--listen --root ROOT` so the test can
    // reach the hub over TCP; the config chain is read the same way in both
    std::fs::create_dir_all(root.join(".macrospace")).unwrap();
    std::fs::write(
        root.join(".macrospace/config.toml"),
        config_header(MACROSPACE_FORMAT),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("ms/.microspace")).unwrap();
    std::fs::write(
        root.join("ms/.microspace/config.toml"),
        config_header(MICROSPACE_FORMAT) + "\n[level]\npackages = []\n",
    )
    .unwrap();

    // the user's own tiers: the fixture's, and a link to expand (`~/`), as the human's `microspace.local.toml` has; the
    // links' expansion is what needs a root, and FXMacroscope starts the hub with no `MICA_MICROSPACE_ROOT` (the
    // harness() removes it) and a hub freezes none of its own
    let config = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let user = config.path().join("fx-agents");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/user-config/fx-agents/macrospace.toml"),
        user.join("macrospace.toml"),
    )
    .unwrap();
    std::fs::write(
        user.join("microspace.local.toml"),
        config_header(MICROSPACE_FORMAT) + "\n[toolbox.links]\n\"~/home-link\" = {}\n",
    )
    .unwrap();
    let mut headless = Listening::start_with(
        state.path(),
        &root,
        &["--tmp-sweep", "dry-run"],
        &[("XDG_CONFIG_HOME", config.path()), ("HOME", home.path())],
    );
    // a client's first look makes the hub list the microspace: read its stream
    // for a few seconds (a hub that ended closes it, and the end is what a
    // panic shows)
    let mut conn = std::net::TcpStream::connect(("127.0.0.1", headless.port())).unwrap();
    conn.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    write!(
        conn,
        "GET /v1/stream HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {}\r\n\r\n",
        headless.token()
    )
    .unwrap();
    let mut reader = BufReader::new(conn);
    let until = Instant::now() + Duration::from_secs(5);
    let mut line = String::new();
    while Instant::now() < until {
        line.clear();
        if let Ok(0) = reader.read_line(&mut line) {
            panic!("the stream closed: the hub ended");
        }
        assert!(
            headless.child.try_wait().unwrap().is_none(),
            "the hub ended"
        );
    }
    assert!(
        headless.child.try_wait().unwrap().is_none(),
        "the hub ended"
    );
    assert_eq!(stream_status(headless.port(), headless.token()), 200);
}
