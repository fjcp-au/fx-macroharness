//! The supervisor, with a stand-in launch step and interpreter: the launcher drops the launch step's flags and
//! runs the interpreter as `-I <script> <args...>`, which runs the script with `/bin/sh` (sourced, so its
//! arguments still end `-I <script> <args...>`, as the orphan check wants), so the declared scripts here are
//! shell, named `.py`.

use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Condvar, Mutex};

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    logs: PathBuf,
    python: PathBuf,
    launcher: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("space");
    let logs = base.join("logs");
    std::fs::create_dir_all(&root).unwrap();
    let python = base.join("python3");
    executable(
        &python,
        "#!/bin/sh\nexec /bin/sh -c 'shift; f=$1; shift; . \"$f\"' sh \"$@\"\n",
    );
    let launcher = base.join("launcher");
    executable(
        &launcher,
        &format!("#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec {} -I \"$@\"\n", python.display()),
    );
    Fixture {
        _dir: dir,
        root,
        logs,
        python,
        launcher,
    }
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl Fixture {
    fn script(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        executable(&path, text);
        path
    }

    fn spec(&self, name: &str, script: &Path, args: &[&str]) -> Spec {
        Spec {
            microspace: "proj/space".into(),
            dir: self.root.clone(),
            name: name.into(),
            title: None,
            script: script.to_path_buf(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            sandbox: None,
        }
    }

    fn config(&self, timing: Timing) -> Config {
        Config {
            launcher: self.launcher.clone(),
            toolbox: PathBuf::from("/no-such-toolbox"),
            logs: self.logs.clone(),
            timing,
        }
    }
}

fn fast() -> Timing {
    Timing {
        backoff: Duration::from_millis(20),
        steady: Duration::from_secs(30),
        limit: 3,
        retry_failed: Duration::from_secs(30),
        retry_lock: Duration::from_millis(100),
        grace: Duration::from_millis(500),
    }
}

/// every report, and a wait for one
#[derive(Clone, Default)]
struct Reports(Arc<(Mutex<Vec<Report>>, Condvar)>);

impl Reports {
    fn sink(&self) -> impl Fn(Report) + Send + 'static {
        let reports = self.clone();
        move |report| {
            let (lock, ready) = &*reports.0;
            lock.lock().unwrap().push(report);
            ready.notify_all();
        }
    }

    fn wait(&self, what: &str, done: impl Fn(&[Report]) -> bool) {
        let (lock, ready) = &*self.0;
        let until = Instant::now() + Duration::from_secs(10);
        let mut reports = lock.lock().unwrap();
        while !done(&reports) {
            let left = until.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no {what} in {reports:#?}");
            reports = ready.wait_timeout(reports, left).unwrap().0;
        }
    }

    fn audits(&self, event: &str) -> Vec<Record> {
        let reports = self.0 .0.lock().unwrap();
        reports
            .iter()
            .filter_map(|report| match report {
                Report::Audit(record) if record.event == event => Some(record.clone()),
                _ => None,
            })
            .collect()
    }

    fn last_rows(&self) -> Vec<ProcessRow> {
        let reports = self.0 .0.lock().unwrap();
        reports
            .iter()
            .rev()
            .find_map(|report| match report {
                Report::Rows(rows) => Some(rows.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }
}

fn has_audit(event: &'static str, count: usize) -> impl Fn(&[Report]) -> bool {
    move |reports| {
        reports
            .iter()
            .filter(|report| matches!(report, Report::Audit(record) if record.event == event))
            .count()
            >= count
    }
}

fn has_state(state: ProcessState) -> impl Fn(&[Report]) -> bool {
    move |reports| {
        reports.iter().rev().find_map(|report| match report {
            Report::Rows(rows) => Some(rows.iter().all(|row| row.state == state)),
            _ => None,
        }) == Some(true)
    }
}

fn wait_for_file(path: &Path) -> String {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if text.ends_with("end\n") {
                return text;
            }
        }
        assert!(Instant::now() < until, "no {}", path.display());
        thread::sleep(Duration::from_millis(20));
    }
}

const SLEEPER: &str = "while :; do sleep 0.05; done\n";

#[test]
fn runs_the_script_with_its_args_in_the_root_and_its_name_set() {
    let fx = fixture();
    let script = fx.script(
        "tell.py",
        &format!("pwd\necho \"$FX_MACROHARNESS_PROCESS\"\necho \"$@\"\necho end\n{SLEEPER}"),
    );
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("teller", &script, &["one", "two words"])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    let rows = reports.last_rows();
    assert_eq!(rows[0].name, "teller");
    assert_eq!(rows[0].microspace, "proj/space");
    assert!(rows[0].pid.is_some());
    let log = fx.logs.join("proj-space-teller.log");
    assert_eq!(rows[0].log, log.display().to_string());
    let text = wait_for_file(&log);
    assert_eq!(
        text,
        format!("{}\nteller\none two words\nend\n", fx.root.display())
    );
    let started = reports.audits("started");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].pid, rows[0].pid);
    supervisor.stop();
    assert_eq!(reports.audits("stopped").len(), 1);
}

#[test]
fn exits_back_off_then_fail() {
    let fx = fixture();
    let script = fx.script("quit.py", "exit 3\n");
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("quitter", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("failed", has_state(ProcessState::Failed));
    let exits = reports.audits("exited");
    assert_eq!(exits.len(), 3);
    assert!(exits.iter().all(|exit| exit.code == Some(3)));
    assert_eq!(reports.audits("restarted").len(), 2);
    assert_eq!(reports.audits("failed").len(), 1);
    supervisor.stop();
    // nothing ran, so nothing was stopped
    assert!(reports.audits("stopped").is_empty());
}

#[test]
fn a_failed_process_is_tried_again() {
    let fx = fixture();
    let script = fx.script("quit.py", "exit 1\n");
    let reports = Reports::default();
    let timing = Timing {
        retry_failed: Duration::from_millis(200),
        ..fast()
    };
    let mut supervisor = Supervisor::start(
        fx.config(timing),
        vec![fx.spec("quitter", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("a second failure", has_audit("failed", 2));
    // after the first failure, a fresh run of exits: three more
    assert_eq!(reports.audits("exited").len(), 6);
    supervisor.stop();
}

#[test]
fn the_end_stops_the_group_and_kills_what_ignores_sigterm() {
    let fx = fixture();
    let polite = fx.script("polite.py", SLEEPER);
    let stubborn = fx.script(
        "stubborn.py",
        &format!("trap '' TERM\necho end > stubborn.ready\n{SLEEPER}"),
    );
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![
            fx.spec("polite", &polite, &[]),
            fx.spec("stubborn", &stubborn, &[]),
        ],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    let pids: Vec<u32> = reports.last_rows().iter().filter_map(|row| row.pid).collect();
    assert_eq!(pids.len(), 2);
    // its trap is set: a SIGTERM before it would end it at once
    wait_for_file(&fx.root.join("stubborn.ready"));
    let began = Instant::now();
    supervisor.stop();
    assert!(began.elapsed() >= fast().grace, "SIGKILL came before the grace");
    for pid in &pids {
        assert!(!alive(*pid), "{pid} still runs");
        // its group too: nothing is left in it
        // SAFETY: signal 0 to a group only checks it exists
        assert_ne!(unsafe { libc::kill(-(*pid as libc::pid_t), 0) }, 0);
    }
    assert_eq!(reports.audits("stopped").len(), 2);
}

#[test]
fn the_end_kills_a_stubborn_grandchild_whose_parent_left_first() {
    let fx = fixture();
    let script = fx.script(
        "parent.py",
        &format!(
            "trap 'exit 0' TERM\n(trap '' TERM; echo end > grand.ready; exec sleep 30) &\necho \"$! end\" > grand.pid\n{SLEEPER}"
        ),
    );
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("parent", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    let text = wait_for_file(&fx.root.join("grand.pid"));
    let grand: u32 = text.split_whitespace().next().unwrap().parse().unwrap();
    wait_for_file(&fx.root.join("grand.ready"));
    supervisor.stop();
    // launchd reaps it once it is killed: give that a moment
    let until = Instant::now() + Duration::from_secs(2);
    while alive(grand) && Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
    }
    let left = alive(grand);
    if left {
        // SAFETY: the test's own grandchild
        unsafe { libc::kill(grand as libc::pid_t, libc::SIGKILL) };
    }
    assert!(!left, "the grandchild {grand} outlived the end");
}

#[test]
fn a_second_harness_shows_elsewhere_then_takes_over() {
    let fx = fixture();
    let script = fx.script("serve.py", SLEEPER);
    let first_reports = Reports::default();
    let mut first = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("server", &script, &[])],
        first_reports.sink(),
    )
    .unwrap();
    first_reports.wait("running", has_state(ProcessState::Running));
    let reports = Reports::default();
    let mut second = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("server", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("elsewhere", has_state(ProcessState::Elsewhere));
    assert_eq!(reports.last_rows()[0].pid, None);
    first.stop();
    reports.wait("taken over", has_state(ProcessState::Running));
    // the first one's child was stopped, not taken for an orphan
    assert!(reports.audits("orphan-stopped").is_empty());
    assert_eq!(reports.audits("elsewhere").len(), 1);
    second.stop();
}

#[test]
fn an_orphan_is_stopped_at_the_next_start() {
    let fx = fixture();
    let script = fx.script("serve.py", SLEEPER);
    std::fs::create_dir_all(&fx.logs).unwrap();
    let mut orphan = Command::new(&fx.python)
        .arg("-I")
        .arg(&script)
        .process_group(0)
        .spawn()
        .unwrap();
    let lock = fx.logs.join("proj-space-server.lock");
    std::fs::write(&lock, format!("{}\n", orphan.id())).unwrap();
    // wait until it runs the script, not the stand-in interpreter
    let until = Instant::now() + Duration::from_secs(10);
    while !runs(orphan.id(), &script, &[]) {
        assert!(Instant::now() < until, "the orphan never ran its script");
        thread::sleep(Duration::from_millis(20));
    }
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("server", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    let stopped = reports.audits("orphan-stopped");
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0].pid, Some(orphan.id()));
    assert!(orphan.wait().unwrap().code().is_none(), "ended by a signal");
    // the lock now names the new child
    let pid = reports.last_rows()[0].pid.unwrap();
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), format!("{pid}\n"));
    supervisor.stop();
}

#[test]
fn a_live_pid_that_runs_something_else_is_left_alone() {
    let fx = fixture();
    let script = fx.script("serve.py", SLEEPER);
    std::fs::create_dir_all(&fx.logs).unwrap();
    let mut other = Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    std::fs::write(
        fx.logs.join("proj-space-server.lock"),
        format!("{}\n", other.id()),
    )
    .unwrap();
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("server", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    assert!(reports.audits("orphan-stopped").is_empty());
    assert!(alive(other.id()));
    supervisor.stop();
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn a_live_pid_with_the_script_in_other_arguments_is_left_alone() {
    let fx = fixture();
    let script = fx.script("serve.py", SLEEPER);
    std::fs::create_dir_all(&fx.logs).unwrap();
    // say, an editor opened on the script: its path in the arguments, but
    // not as the declared process runs it
    let mut other = Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 30; :")
        .arg(&script)
        .process_group(0)
        .spawn()
        .unwrap();
    let named = |args: Vec<Vec<u8>>| {
        args.iter()
            .any(|arg| arg.as_slice() == script.as_os_str().as_encoded_bytes())
    };
    let until = Instant::now() + Duration::from_secs(10);
    while !arguments(other.id()).is_some_and(named) {
        assert!(Instant::now() < until, "it never ran the script");
        thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(
        fx.logs.join("proj-space-server.lock"),
        format!("{}\n", other.id()),
    )
    .unwrap();
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("server", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    assert!(reports.audits("orphan-stopped").is_empty());
    assert!(alive(other.id()));
    supervisor.stop();
    // SAFETY: the test's own child's group (its sleep too)
    unsafe { libc::kill(-(other.id() as libc::pid_t), libc::SIGKILL) };
    other.wait().unwrap();
}

#[test]
fn the_lock_is_not_inherited() {
    let dir = tempfile::tempdir().unwrap();
    let lock = take_lock(&dir.path().join("x.lock")).unwrap().unwrap();
    // SAFETY: reads the flags of a descriptor this test owns
    let flags = unsafe { libc::fcntl(lock.as_raw_fd(), libc::F_GETFD) };
    assert_ne!(flags & libc::FD_CLOEXEC, 0);
    // and a second open of it is refused while it is held
    assert!(take_lock(&dir.path().join("x.lock")).unwrap().is_none());
    drop(lock);
    assert!(take_lock(&dir.path().join("x.lock")).unwrap().is_some());
}

#[test]
fn logs_go_under_the_state_folder() {
    assert_eq!(
        logs_dir(Path::new("/s"), "proj-0123"),
        Path::new("/s/macroharness/processes/proj-0123")
    );
}

#[test]
fn a_launcher_that_cannot_start_backs_off_then_fails() {
    let fx = fixture();
    let script = fx.script("quit.py", "exit 0\n");
    let reports = Reports::default();
    let mut config = fx.config(fast());
    config.launcher = fx.root.join("no-such-launcher");
    let mut supervisor = Supervisor::start(
        config,
        vec![fx.spec("quitter", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("failed", has_state(ProcessState::Failed));
    let refused = reports.audits("start-failed");
    assert!(!refused.is_empty());
    let detail = refused[0].detail.as_deref().unwrap();
    assert!(detail.starts_with("can't start "), "{detail}");
    supervisor.stop();
}

#[test]
fn a_lock_file_that_cannot_be_opened_fails_the_process() {
    let fx = fixture();
    let script = fx.script("quit.py", "exit 0\n");
    // a folder where the lock file goes
    std::fs::create_dir_all(fx.logs.join("proj-space-quitter.lock")).unwrap();
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("quitter", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("failed", has_state(ProcessState::Failed));
    let refused = reports.audits("start-failed");
    let detail = refused[0].detail.as_deref().unwrap();
    assert!(detail.starts_with("can't open "), "{detail}");
    supervisor.stop();
}

#[test]
fn a_stopped_process_stays_stopped_until_started() {
    let fx = fixture();
    let script = fx.script("polite.py", SLEEPER);
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("polite", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    let pid = reports.last_rows()[0].pid.unwrap();
    supervisor.stop_process("proj/space", "polite");
    reports.wait("stopped", has_state(ProcessState::Stopped));
    let row = &reports.last_rows()[0];
    assert_eq!(row.pid, None);
    assert!(!alive(pid));
    // no backoff restart follows
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(reports.audits("started").len(), 1);
    assert!(reports.audits("restarted").is_empty());
    assert_eq!(reports.audits("stop-asked").len(), 1);
    supervisor.start_process("proj/space", "polite");
    reports.wait("running again", has_state(ProcessState::Running));
    assert_eq!(reports.audits("start-asked").len(), 1);
    assert_ne!(reports.last_rows()[0].pid, Some(pid));
    supervisor.stop();
}

#[test]
fn a_stop_kills_what_ignores_sigterm() {
    let fx = fixture();
    let stubborn = fx.script(
        "stubborn.py",
        &format!("trap '' TERM\necho end > stubborn.ready\n{SLEEPER}"),
    );
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("stubborn", &stubborn, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    wait_for_file(&fx.root.join("stubborn.ready"));
    let pid = reports.last_rows()[0].pid.unwrap();
    supervisor.stop_process("proj/space", "stubborn");
    reports.wait("stopped", has_state(ProcessState::Stopped));
    assert!(!alive(pid));
    supervisor.stop();
}

#[test]
fn a_stop_of_an_unknown_process_does_nothing() {
    let fx = fixture();
    let script = fx.script("polite.py", SLEEPER);
    let reports = Reports::default();
    let mut supervisor = Supervisor::start(
        fx.config(fast()),
        vec![fx.spec("polite", &script, &[])],
        reports.sink(),
    )
    .unwrap();
    reports.wait("running", has_state(ProcessState::Running));
    supervisor.stop_process("proj/space", "nobody");
    supervisor.start_process("proj/space", "polite");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(reports.last_rows()[0].state, ProcessState::Running);
    assert!(reports.audits("stop-asked").is_empty());
    supervisor.stop();
}

/// what the launch step is given: its whole command line, written by a launcher that runs nothing
fn launch_args(fx: &Fixture, spec: &Spec) -> Vec<String> {
    let record = fx.logs.parent().unwrap().join("argv");
    let launcher = fx.logs.parent().unwrap().join("recorder");
    executable(&launcher, &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\n", record.display()));
    std::fs::create_dir_all(&fx.logs).unwrap();
    let mut child = spawn(spec, &fx.logs.join("recorded.log"), &launcher, Path::new("/the/toolbox")).unwrap();
    child.wait().unwrap();
    std::fs::read_to_string(record).unwrap().lines().map(String::from).collect()
}

#[test]
fn a_host_process_is_launched_with_no_sandbox_flags() {
    let fx = fixture();
    let script = fx.script("host.py", "echo\n");
    let argv = launch_args(&fx, &fx.spec("host", &script, &["a"]));
    let dir = fx.root.display().to_string();
    assert_eq!(
        argv,
        ["--declared-launch", "--microspace", &dir, "--toolbox", "/the/toolbox", "--", &script.display().to_string(), "a"]
    );
}

#[test]
fn a_sandboxed_process_is_launched_with_sandboxed_and_the_fenced_links() {
    let fx = fixture();
    let script = fx.script("boxed.py", "echo\n");
    let mut spec = fx.spec("boxed", &script, &[]);
    spec.sandbox = Some(Sandbox {
        links: vec!["--links".into(), "[]".into()],
    });
    let argv = launch_args(&fx, &spec);
    let dir = fx.root.display().to_string();
    assert_eq!(
        argv,
        ["--declared-launch", "--microspace", &dir, "--toolbox", "/the/toolbox", "--sandboxed", "--links", "[]", "--", &script.display().to_string()]
    );
}
