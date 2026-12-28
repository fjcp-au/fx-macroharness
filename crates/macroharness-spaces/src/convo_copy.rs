//! Giving a copied package a new identity: the harness never writes a
//! package itself. MICA's own `fx-microharness --new-agent-from-copy PATH`,
//! run in the microspace, writes the package a new stamp and drops the
//! copied `claude-session` and lock (fx-microprotocol's
//! `docs/agent-packages.md`, "New agent from a copy").
//!
//! - **The exit codes:** 0 made (the last line of standard output is the new
//!   stamp), 1 refused (no package there, or an I/O error), 2 usage, 3 locked
//!   (another live session holds it); any code but 0 and 3 is a refusal,
//!   with standard error shown
//! - **`Copier`:** what runs it; `CommandCopier` runs MICA's command

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::convo_rename::{captured, Failed};

/// how a one-shot `--new-agent-from-copy` ended
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Made {
    /// a new agent: its stamp
    Done(String),
    /// refused, with the text for the person
    Refused(String),
    /// another live session holds the package (exit 3), with its text
    Locked(String),
}

/// what a copy calls when it is over
pub type MadeDone = Box<dyn FnOnce(Made) + Send>;

/// what makes a copied package a new agent, in a microspace
pub trait Copier: Send {
    /// make the package at `path` (from the microspace's root) a new agent,
    /// off the caller's thread (the hub's), then call `done`
    fn make(&mut self, microspace: PathBuf, path: String, done: MadeDone);
}

/// `fx-microharness --new-agent-from-copy PATH`, in the microspace
pub struct CommandCopier {
    pub program: String,
    /// how long the command may run before it is killed
    pub timeout: Duration,
}

impl CommandCopier {
    pub const PROGRAM: &str = "fx-microharness";
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    /// the exit code of a package another live session holds
    pub const LOCKED: i32 = 3;

    /// run the command here, waiting for it up to the timeout
    pub fn run(&self, microspace: &Path, path: &str) -> Made {
        match captured(
            &self.program,
            &["--new-agent-from-copy", path],
            microspace,
            self.timeout,
        ) {
            Ok(ran) => outcome(ran.code, &ran.stdout, &ran.stderr, &ran.status),
            Err(Failed::Spawn(err)) => Made::Refused(format!("can't run {}: {err}", self.program)),
            Err(Failed::Timeout) => Made::Refused(format!(
                "no new agent (timeout): {} took more than {} s",
                self.program,
                self.timeout.as_secs_f32()
            )),
            Err(Failed::Wait(err)) => {
                Made::Refused(format!("can't wait for {}: {err}", self.program))
            }
        }
    }
}

/// what an exit means (`code`: none for a signal; `status`: its text)
pub fn outcome(code: Option<i32>, stdout: &str, stderr: &str, status: &str) -> Made {
    let said = |fallback: String| {
        if stderr.is_empty() {
            fallback
        } else {
            stderr.to_owned()
        }
    };
    match code {
        Some(0) => match stdout
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
        {
            Some(stamp) => Made::Done(stamp.to_owned()),
            None => Made::Refused(
                "fx-microharness --new-agent-from-copy named no new stamp".to_owned(),
            ),
        },
        Some(CommandCopier::LOCKED) => Made::Locked(said(
            "another live session holds the package".to_owned(),
        )),
        _ => Made::Refused(said(format!("no new agent ({status})"))),
    }
}

impl Default for CommandCopier {
    fn default() -> Self {
        let installed = crate::installed::installed_program(Self::PROGRAM);
        Self {
            program: installed
                .map_or_else(|| Self::PROGRAM.into(), |path| path.display().to_string()),
            timeout: Self::TIMEOUT,
        }
    }
}

impl Copier for CommandCopier {
    fn make(&mut self, microspace: PathBuf, path: String, done: MadeDone) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || done(this.run(&microspace, &path)));
    }
}

#[cfg(test)]
mod tests;
