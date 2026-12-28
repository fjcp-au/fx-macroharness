//! Archiving an agent: the harness never moves an agent itself. MICA's own
//! `fx-microharness --archive-agent TARGET --by WHO --json`, run in the
//! microspace, takes the agent's lock, moves it into the `z_archive/` beside
//! it, writes its archived mark and clears the microspace's mail recipient
//! if it named it.
//!
//! - **`by`:** `human` for a request (the menu), `auto` for the timer
//! - **The answer:** exit 0 and `{"conversation", "archived", "mail_recipient_cleared"}`
//!   on standard output, `archived` the path from the microspace root; any
//!   other exit and `{"error": KIND, "message": TEXT}` on standard error,
//!   as `--delete-agent` writes it
//! - **`Archiver`:** what runs it; `CommandArchiver` runs MICA's command
//! - **The sweep:** `fx-microharness --sweep-archive DAYS --json`, in each
//!   microspace, deletes the archived agents whose `archived.at` is more
//!   than `DAYS` days old; exit 0 (all deleted) or 1 (one failed) and
//!   `{"deleted": [ID...], "failed": [{"agent", "message"}...]}` on
//!   standard output

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::convo_delete::said_failure;
use crate::convo_rename::{captured, Failed};

/// what an archive reports on success
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
    /// the agent's directory name, as MICA names it
    pub conversation: String,
    /// where it went, from the microspace root (`z_archive/fox.agent`)
    pub archived: String,
    pub mail_recipient_cleared: bool,
}

/// why an archive did not happen
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// MICA's kind (`locked`, `not-found`, `ambiguous`, `io`), or the
    /// harness's own (`failed`, `timeout`)
    pub kind: String,
    /// the sentence for the person
    pub message: String,
}

impl Refused {
    /// a live session holds the agent (it started meanwhile)
    pub fn locked(&self) -> bool {
        self.kind == "locked"
    }
}

/// what a sweep of one microspace reports
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Swept {
    /// the agents deleted, as MICA names them
    pub deleted: Vec<String>,
    /// each `(agent, message)` MICA could not delete
    pub failed: Vec<(String, String)>,
}

/// what an archive calls when it is over
pub type ArchiveDone = Box<dyn FnOnce(Result<Archived, Refused>) + Send>;

/// what a sweep calls when it is over: each microspace's outcome, in order
pub type SweepDone = Box<dyn FnOnce(Vec<(PathBuf, Result<Swept, Refused>)>) + Send>;

/// what archives an agent, in a microspace, and sweeps the old archived ones
pub trait Archiver: Send {
    /// archive `id` as asked by `by`, off the caller's thread (the hub's),
    /// then call `done`
    fn archive(&mut self, microspace: PathBuf, id: String, by: String, done: ArchiveDone);

    /// sweep each microspace, deleting the agents archived more than
    /// `days` days ago, off the caller's thread, then call `done`
    fn sweep(&mut self, microspaces: Vec<PathBuf>, days: u64, done: SweepDone);
}

/// `fx-microharness --archive-agent ID --by BY --json`, in the microspace
pub struct CommandArchiver {
    pub program: String,
    /// how long the command may run before it is killed
    pub timeout: Duration,
}

impl CommandArchiver {
    pub const PROGRAM: &str = "fx-microharness";
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    /// how long a sweep of one microspace may run (it deletes whole
    /// transcripts)
    pub const SWEEP_TIMEOUT: Duration = Duration::from_secs(120);

    /// run the command here, waiting for it up to the timeout
    pub fn run(&self, microspace: &Path, id: &str, by: &str) -> Result<Archived, Refused> {
        let ran = self.ran(
            microspace,
            &["--archive-agent", id, "--by", by, "--json"],
            self.timeout,
            "agent not archived",
        )?;
        if ran.code == Some(0) {
            return parse_archived(&ran.stdout).map_err(|message| refused("failed", message));
        }
        Err(failure(&ran, "agent not archived"))
    }

    /// sweep one microspace here, waiting for it up to the sweep's timeout:
    /// exit 1 still reports what it deleted, and what it could not
    pub fn sweep_one(&self, microspace: &Path, days: u64) -> Result<Swept, Refused> {
        let days = days.to_string();
        let ran = self.ran(
            microspace,
            &["--sweep-archive", &days, "--json"],
            Self::SWEEP_TIMEOUT,
            "archive not swept",
        )?;
        if matches!(ran.code, Some(0 | 1)) {
            if let Ok(swept) = parse_swept(&ran.stdout) {
                return Ok(swept);
            }
            if ran.code == Some(0) {
                return Err(refused(
                    "failed",
                    "fx-microharness --sweep-archive said something unreadable".into(),
                ));
            }
        }
        Err(failure(&ran, "archive not swept"))
    }

    /// run the program with `args` in the microspace, up to `timeout`; a
    /// failure to run it is a refusal, `what` its sentence's start
    fn ran(
        &self,
        microspace: &Path,
        args: &[&str],
        timeout: Duration,
        what: &str,
    ) -> Result<crate::convo_rename::Ran, Refused> {
        captured(&self.program, args, microspace, timeout).map_err(|failed| match failed {
            Failed::Spawn(err) => refused("failed", format!("can't run {}: {err}", self.program)),
            Failed::Timeout => refused(
                "timeout",
                format!(
                    "{what} (timeout): {} took more than {} s",
                    self.program,
                    timeout.as_secs_f32()
                ),
            ),
            Failed::Wait(err) => {
                refused("failed", format!("can't wait for {}: {err}", self.program))
            }
        })
    }
}

fn refused(kind: &str, message: String) -> Refused {
    Refused {
        kind: kind.into(),
        message,
    }
}

/// MICA's refusal on standard error, else its exit and standard error
fn failure(ran: &crate::convo_rename::Ran, what: &str) -> Refused {
    match said_failure(&ran.stderr) {
        Some((kind, message)) => {
            let message = format!("{what} ({kind}): {message}");
            refused(&kind, message)
        }
        None => refused("failed", format!("{what} ({}): {}", ran.status, ran.stderr)),
    }
}

impl Default for CommandArchiver {
    fn default() -> Self {
        let installed = crate::installed::installed_program(Self::PROGRAM);
        Self {
            program: installed
                .map_or_else(|| Self::PROGRAM.into(), |path| path.display().to_string()),
            timeout: Self::TIMEOUT,
        }
    }
}

impl Archiver for CommandArchiver {
    fn archive(&mut self, microspace: PathBuf, id: String, by: String, done: ArchiveDone) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || done(this.run(&microspace, &id, &by)));
    }

    /// one thread for all the microspaces, one after another
    fn sweep(&mut self, microspaces: Vec<PathBuf>, days: u64, done: SweepDone) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || {
            let swept = microspaces
                .into_iter()
                .map(|dir| {
                    let result = this.sweep_one(&dir, days);
                    (dir, result)
                })
                .collect();
            done(swept);
        });
    }
}

/// the last JSON line of standard output: `deleted`, and `failed`'s
/// `agent` and `message`
fn parse_swept(stdout: &str) -> Result<Swept, String> {
    let said: Value = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok().filter(Value::is_object))
        .ok_or("fx-microharness --sweep-archive said something unreadable")?;
    let deleted = said
        .get("deleted")
        .and_then(Value::as_array)
        .ok_or("fx-microharness --sweep-archive named no deletions")?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let failed = said
        .get("failed")
        .and_then(Value::as_array)
        .map(|failed| {
            failed
                .iter()
                .map(|one| {
                    let text = |name: &str| {
                        one.get(name)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    };
                    (text("agent"), text("message"))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Swept { deleted, failed })
}

/// the last JSON line of standard output (a warning may come on standard
/// error, never here)
fn parse_archived(stdout: &str) -> Result<Archived, String> {
    let said: Value = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .ok_or("fx-microharness --archive-agent said something unreadable")?;
    let text = |name: &str| {
        said.get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Ok(Archived {
        conversation: text("conversation")
            .ok_or("fx-microharness --archive-agent named no agent")?,
        archived: text("archived").ok_or("fx-microharness --archive-agent named no place")?,
        mail_recipient_cleared: said
            .get("mail_recipient_cleared")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

#[cfg(test)]
mod tests;
