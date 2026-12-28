//! Renaming an inactive conversation: the harness never moves a
//! conversation's directory itself. MICA's own
//! `fx-microharness --rename-agent TARGET NAME`, run in the microspace, takes
//! the conversation's lock and renames it (fx-microprotocol's
//! `docs/rename-agent.md`). A live one is renamed by its own MICA instead.
//!
//! - **The exit codes:** 0 renamed (standard output is the new directory
//!   name), 1 refused, 3 locked (another live session holds it: it went live
//!   meanwhile); any other code is a refusal, with standard error shown
//! - **`Renamer`:** what runs it; `CommandRenamer` runs MICA's command

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// how a one-shot rename ended
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Renamed {
    /// renamed: the new directory name
    Done(String),
    /// refused, with the text for the person
    Refused(String),
    /// another live session holds the conversation (exit 3), with its text
    Locked(String),
}

/// what a rename calls when it is over
pub type RenameDone = Box<dyn FnOnce(Renamed) + Send>;

/// what renames a conversation, in a microspace
pub trait Renamer: Send {
    /// rename `target` (a stamp or a directory name) off the caller's
    /// thread (the hub's), then call `done`
    fn rename(&mut self, microspace: PathBuf, target: String, name: String, done: RenameDone);
}

/// `fx-microharness --rename-agent TARGET NAME`, in the microspace
pub struct CommandRenamer {
    pub program: String,
    /// how long the command may run before it is killed
    pub timeout: Duration,
}

impl CommandRenamer {
    pub const PROGRAM: &str = "fx-microharness";
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    /// the exit code of a conversation another live session holds
    pub const LOCKED: i32 = 3;

    /// run the command here, waiting for it up to the timeout
    pub fn run(&self, microspace: &Path, target: &str, name: &str) -> Renamed {
        match captured(
            &self.program,
            &["--rename-agent", target, name],
            microspace,
            self.timeout,
        ) {
            Ok(ran) => outcome(ran.code, &ran.stdout, &ran.stderr, &ran.status),
            Err(Failed::Spawn(err)) => {
                Renamed::Refused(format!("can't run {}: {err}", self.program))
            }
            Err(Failed::Timeout) => Renamed::Refused(format!(
                "not renamed (timeout): {} took more than {} s",
                self.program,
                self.timeout.as_secs_f32()
            )),
            Err(Failed::Wait(err)) => {
                Renamed::Refused(format!("can't wait for {}: {err}", self.program))
            }
        }
    }
}

/// how a command run by `captured` ended
pub struct Ran {
    /// none for a signal
    pub code: Option<i32>,
    /// trimmed
    pub stdout: String,
    /// trimmed
    pub stderr: String,
    /// the exit status, as text
    pub status: String,
}

/// why `captured` has no exit
pub enum Failed {
    Spawn(std::io::Error),
    /// killed at the timeout
    Timeout,
    Wait(std::io::Error),
}

/// run `program` with `args` in `dir`, its output read as it writes, killed
/// after `timeout`
pub fn captured(
    program: &str,
    args: &[&str],
    dir: &Path,
    timeout: Duration,
) -> Result<Ran, Failed> {
    let spawned = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = spawned.map_err(Failed::Spawn)?;
    // read as it writes, so a full pipe never holds it up
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).trim().to_owned()
        })
    };
    let stdout = reader(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = reader(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let give_up = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < give_up => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failed::Timeout);
            }
            Err(err) => return Err(Failed::Wait(err)),
        }
    };
    Ok(Ran {
        code: status.code(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
        status: status.to_string(),
    })
}

/// what an exit means (`code`: none for a signal; `status`: its text)
pub fn outcome(code: Option<i32>, stdout: &str, stderr: &str, status: &str) -> Renamed {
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
            Some(name) => Renamed::Done(name.to_owned()),
            None => {
                Renamed::Refused("fx-microharness --rename-agent named no conversation".to_owned())
            }
        },
        Some(CommandRenamer::LOCKED) => Renamed::Locked(said(
            "another live session holds the conversation".to_owned(),
        )),
        _ => Renamed::Refused(said(format!("not renamed ({status})"))),
    }
}

impl Default for CommandRenamer {
    fn default() -> Self {
        let installed = crate::installed::installed_program(Self::PROGRAM);
        Self {
            program: installed
                .map_or_else(|| Self::PROGRAM.into(), |path| path.display().to_string()),
            timeout: Self::TIMEOUT,
        }
    }
}

impl Renamer for CommandRenamer {
    fn rename(&mut self, microspace: PathBuf, target: String, name: String, done: RenameDone) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || done(this.run(&microspace, &target, &name)));
    }
}

#[cfg(test)]
mod tests;
