//! A call reminder's short-lived run (the suite's design repo's
//! `docs/designs/2026-12-08-100857-reminder-runs-script-design.md`, "Firing (maha)"): a reminder
//! that holds a tool call runs it with no model, through MICA's `reminder-run`.
//!
//! - **The run:** `<mica> reminder-run --package P --id X`, maha's own child, started in the
//!   agent's microspace (`reminder-run` needs one, and maha's own directory is none), in a process
//!   group of its own, so a kill takes the toolbox child it started too
//! - **Off the hub thread:** a thread of its own waits for it and drains its pipes; what it
//!   printed comes back to the hub as a [`HubMsg::ReminderRan`]
//! - **The limit:** the reminder's timeout plus [`KILL_GRACE`]; past it the group is killed (MICA
//!   kills the call at the timeout itself: the grace is for MICA to report it)
//! - **The harness stops:** every run still going is killed with it ([`ReminderRunner::stop_all`])

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::fencing::drain;

/// how long past its timeout a run has to report before it is killed
pub(super) const KILL_GRACE: Duration = Duration::from_secs(10);

/// how long a run's pipes are waited for once it has ended (a child of its may hold them)
const PIPE_WAIT: Duration = Duration::from_millis(500);

/// how a short-lived run's process ended
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunEnded {
    /// its exit code; none: killed, or ended by a signal
    pub code: Option<i32>,
    /// maha killed it at its limit
    pub killed: bool,
    /// what it printed on stdout: its result as JSON, once it got that far
    pub stdout: String,
    /// what it printed on stderr
    pub stderr: String,
}

/// what a run's end is handed: how it ended (called once, on another thread)
pub type RunDone = Box<dyn FnOnce(RunEnded) + Send>;

/// starts call reminders' short-lived runs
pub trait ReminderRunner: Send {
    /// starts `<mica> reminder-run --package P --id X` in the microspace `dir`, killed past
    /// `limit`; `done` is called once it ends; an error: it never started (and `done` is never
    /// called)
    fn start(
        &mut self,
        mica: &str,
        dir: &Path,
        package: &Path,
        id: &str,
        limit: Duration,
        done: RunDone,
    ) -> Result<(), String>;

    /// kills every run still going, as the harness stops
    fn stop_all(&mut self);
}

/// the harness's runner: a real process per run
#[derive(Default)]
pub(super) struct ProcessRunner {
    /// the process groups of the runs still going
    groups: Arc<Mutex<BTreeSet<u32>>>,
}

/// signals the process group `pid` leads (never the harness's own: `pid` 0 is refused)
fn kill_group(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pid <= 0 {
        return;
    }
    // SAFETY: a plain syscall on a process group
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}

/// what a pipe gave, as text, waited for no longer than [`PIPE_WAIT`]
fn text_of(pipe: &std::sync::mpsc::Receiver<Vec<u8>>) -> String {
    let bytes = pipe.recv_timeout(PIPE_WAIT).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl ReminderRunner for ProcessRunner {
    fn start(
        &mut self,
        mica: &str,
        dir: &Path,
        package: &Path,
        id: &str,
        limit: Duration,
        done: RunDone,
    ) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new(mica)
            .current_dir(dir)
            .arg("reminder-run")
            .arg("--package")
            .arg(package)
            .arg("--id")
            .arg(id)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|err| format!("{mica} reminder-run: {err}"))?;
        let pid = child.id();
        self.groups.lock().unwrap_or_else(|e| e.into_inner()).insert(pid);
        let groups = self.groups.clone();
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let spawned = std::thread::Builder::new()
            .name("reminder-run".into())
            .spawn(move || {
                let deadline = Instant::now() + limit;
                let mut killed = false;
                let status = loop {
                    match child.try_wait() {
                        Ok(Some(status)) => break Some(status),
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Ok(None) => {
                            killed = true;
                            kill_group(pid);
                            break child.wait().ok();
                        }
                        Err(_) => break None,
                    }
                };
                groups.lock().unwrap_or_else(|e| e.into_inner()).remove(&pid);
                done(RunEnded {
                    code: if killed { None } else { status.and_then(|s| s.code()) },
                    killed,
                    stdout: text_of(&stdout),
                    stderr: text_of(&stderr),
                });
            });
        spawned.map(|_| ()).map_err(|err| {
            kill_group(pid);
            format!("reminder-run's waiting thread: {err}")
        })
    }

    fn stop_all(&mut self) {
        let groups = std::mem::take(&mut *self.groups.lock().unwrap_or_else(|e| e.into_inner()));
        for pid in groups {
            kill_group(pid);
        }
    }
}

/// the runner of a unit test that names none: no run ever starts
struct NoRunner;

impl ReminderRunner for NoRunner {
    fn start(
        &mut self,
        _: &str,
        _: &Path,
        _: &Path,
        _: &str,
        _: Duration,
        _: RunDone,
    ) -> Result<(), String> {
        Err("no reminder-run in unit tests".into())
    }

    fn stop_all(&mut self) {}
}

/// a harness's runner; in unit tests one that never starts a run
pub(super) fn default_runner() -> Box<dyn ReminderRunner> {
    if cfg!(test) {
        Box::new(NoRunner)
    } else {
        Box::new(ProcessRunner::default())
    }
}

/// `reminder-run` as a test sees it: each run's package, id and limit recorded, and held until
/// the test ends it ([`FakeRuns::finish`]); a start fails once the test says
#[cfg(test)]
#[derive(Clone, Default)]
pub struct FakeRuns(pub Arc<Mutex<FakeRunState>>);

#[cfg(test)]
#[derive(Default)]
pub struct FakeRunState {
    /// each run started: its package, its reminder's id and its limit
    pub started: Vec<(std::path::PathBuf, String, Duration)>,
    /// the microspace each run was started in, in the order of `started`
    pub dirs: Vec<std::path::PathBuf>,
    /// the runs not ended yet, by reminder id
    pub going: Vec<(String, RunDone)>,
    /// every start fails, with this
    pub fail: Option<String>,
    /// how many times the harness stopped them all
    pub stopped: usize,
}

#[cfg(test)]
impl FakeRuns {
    /// the runs started so far: each one's package, id and limit
    pub fn started(&self) -> Vec<(std::path::PathBuf, String, Duration)> {
        self.0.lock().unwrap().started.clone()
    }

    /// the microspace each run started so far was started in
    pub fn dirs(&self) -> Vec<std::path::PathBuf> {
        self.0.lock().unwrap().dirs.clone()
    }

    /// how many runs are still going
    pub fn going(&self) -> usize {
        self.0.lock().unwrap().going.len()
    }

    /// every start fails from now, with `why` (`None`: they start again)
    pub fn fail(&self, why: Option<&str>) {
        self.0.lock().unwrap().fail = why.map(str::to_owned);
    }

    /// ends the oldest run of reminder `id` still going, as `ended`; whether there was one
    pub fn finish(&self, id: &str, ended: RunEnded) -> bool {
        let done = {
            let mut state = self.0.lock().unwrap();
            let Some(at) = state.going.iter().position(|(going, _)| going == id) else {
                return false;
            };
            state.going.remove(at).1
        };
        done(ended);
        true
    }

    /// waits until `n` runs have started, and gives them
    pub fn wait_started(&self, n: usize, wait: Duration) -> Vec<(std::path::PathBuf, String, Duration)> {
        let until = Instant::now() + wait;
        loop {
            let started = self.started();
            if started.len() >= n {
                return started;
            }
            assert!(Instant::now() < until, "{n} runs within the wait: {started:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
impl ReminderRunner for FakeRuns {
    fn start(
        &mut self,
        _mica: &str,
        dir: &Path,
        package: &Path,
        id: &str,
        limit: Duration,
        done: RunDone,
    ) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        if let Some(why) = &state.fail {
            return Err(why.clone());
        }
        state.dirs.push(dir.to_owned());
        state.started.push((package.to_owned(), id.to_owned(), limit));
        state.going.push((id.to_owned(), done));
        Ok(())
    }

    fn stop_all(&mut self) {
        let mut state = self.0.lock().unwrap();
        state.going.clear();
        state.stopped += 1;
    }
}

#[cfg(test)]
mod tests {
    //! the real runner on a fake `reminder-run`: a shell script standing in for MICA

    use super::*;
    use std::sync::mpsc;

    /// a script at `dir/mica` that runs `body` (its arguments in `$@`)
    fn fake_mica(dir: &Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("mica");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    /// starts a run of `mica` in `/` and waits for its end
    fn run(mica: &str, limit: Duration) -> RunEnded {
        run_in(mica, Path::new("/"), limit)
    }

    /// starts a run of `mica` in `dir` and waits for its end
    fn run_in(mica: &str, dir: &Path, limit: Duration) -> RunEnded {
        let (tx, rx) = mpsc::channel();
        let mut runner = ProcessRunner::default();
        runner
            .start(mica, dir, Path::new("/pkg/boss.agent"), "r1", limit, Box::new(move |ended| {
                let _ = tx.send(ended);
            }))
            .unwrap();
        rx.recv_timeout(Duration::from_secs(20)).expect("the run ends")
    }

    #[test]
    fn a_run_gets_its_package_and_id_and_its_output_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let mica = fake_mica(dir.path(), r#"echo "{\"args\":\"$*\"}"; echo oops >&2; exit 3"#);
        let ended = run(&mica, Duration::from_secs(10));
        assert_eq!(ended.code, Some(3));
        assert!(!ended.killed);
        assert_eq!(ended.stdout.trim(), r#"{"args":"reminder-run --package /pkg/boss.agent --id r1"}"#);
        assert_eq!(ended.stderr.trim(), "oops");
    }

    #[test]
    fn a_run_starts_in_the_microspace_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let space = tempfile::tempdir().unwrap();
        let mica = fake_mica(dir.path(), "pwd");
        let ended = run_in(&mica, space.path(), Duration::from_secs(10));
        let here = std::fs::canonicalize(space.path()).unwrap();
        assert_eq!(std::fs::canonicalize(ended.stdout.trim()).unwrap(), here);
    }

    #[test]
    fn a_run_past_its_limit_is_killed_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("child-lived");
        // a child of the run's that would outlive it, as a toolbox child would
        let body = format!("(sleep 2; touch '{}') &\nsleep 30", mark.display());
        let mica = fake_mica(dir.path(), &body);
        let started = Instant::now();
        let ended = run(&mica, Duration::from_millis(300));
        assert!(ended.killed);
        assert_eq!(ended.code, None);
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_secs(3));
        assert!(!mark.exists(), "the run's child was killed with it");
    }

    #[test]
    fn a_program_that_isnt_there_is_an_error_and_no_end() {
        let mut runner = ProcessRunner::default();
        let started = runner.start(
            "/nowhere/fx-microharness",
            Path::new("/"),
            Path::new("/pkg"),
            "r1",
            Duration::from_secs(1),
            Box::new(|_| panic!("no end for a run that never started")),
        );
        assert!(started.unwrap_err().contains("reminder-run"));
    }

    #[test]
    fn stopping_all_kills_the_runs_still_going() {
        let dir = tempfile::tempdir().unwrap();
        let mica = fake_mica(dir.path(), "sleep 30");
        let (tx, rx) = mpsc::channel();
        let mut runner = ProcessRunner::default();
        runner
            .start(&mica, Path::new("/"), Path::new("/pkg"), "r1", Duration::from_secs(60), Box::new(move |ended| {
                let _ = tx.send(ended);
            }))
            .unwrap();
        runner.stop_all();
        let ended = rx.recv_timeout(Duration::from_secs(10)).expect("the run ends once killed");
        assert_eq!(ended.code, None);
    }
}
