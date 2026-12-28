//! Making another Claude account the active one, for the pacer's switch
//! (`[pacing] accounts`, 213420; design: the suite's design repo's
//! `docs/2026-12-02-pacer-switches-accounts-design.md`, "The switch"): the
//! harness never writes `claude-accounts.json` itself. MICA's own
//! `fx-microharness --claude-account NAME`, as FXMacroscope's menu runs it,
//! is the record's one writer, under its lock.
//!
//! - **The answer:** exit 0 is switched; anything else is a failure, with
//!   its standard error (or its status) as the reason
//! - **`AccountSwitcher`:** what runs it; `CommandAccountSwitcher` runs
//!   MICA's command

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::convo_rename::{captured, Failed};

/// what a switch calls when it is over: done, or why not
pub type AccountDone = Box<dyn FnOnce(Result<(), String>) + Send>;

/// what makes a Claude account the active one
pub trait AccountSwitcher: Send {
    /// make `name` (as stored: `default` for the base account) active,
    /// running in `dir`, off the caller's thread (the hub's), then call
    /// `done`
    fn switch(&mut self, dir: PathBuf, name: String, done: AccountDone);
}

/// `fx-microharness --claude-account NAME`
pub struct CommandAccountSwitcher {
    pub program: String,
    /// how long the command may run before it is killed
    pub timeout: Duration,
}

impl CommandAccountSwitcher {
    pub const PROGRAM: &str = "fx-microharness";
    pub const TIMEOUT: Duration = Duration::from_secs(30);

    /// run the command in `dir`, waiting for it up to the timeout
    pub fn run(&self, dir: &Path, name: &str) -> Result<(), String> {
        match captured(&self.program, &["--claude-account", name], dir, self.timeout) {
            Ok(ran) if ran.code == Some(0) => Ok(()),
            Ok(ran) => Err(match ran.stderr.lines().last() {
                Some(said) if !said.trim().is_empty() => said.trim().to_owned(),
                _ => format!("{} {}", self.program, ran.status),
            }),
            Err(Failed::Spawn(err)) => Err(format!("can't run {}: {err}", self.program)),
            Err(Failed::Timeout) => Err(format!(
                "{} took more than {} s",
                self.program,
                self.timeout.as_secs_f32()
            )),
            Err(Failed::Wait(err)) => Err(format!("can't wait for {}: {err}", self.program)),
        }
    }
}

impl Default for CommandAccountSwitcher {
    fn default() -> Self {
        let installed = crate::installed::installed_program(Self::PROGRAM);
        Self {
            program: installed
                .map_or_else(|| Self::PROGRAM.into(), |path| path.display().to_string()),
            timeout: Self::TIMEOUT,
        }
    }
}

impl AccountSwitcher for CommandAccountSwitcher {
    fn switch(&mut self, dir: PathBuf, name: String, done: AccountDone) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || done(this.run(&dir, &name)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a program that runs `script` under `sh`, its arguments `$1`...
    fn program(script: &str) -> (tempfile::TempDir, CommandAccountSwitcher) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fake-microharness");
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let switcher = CommandAccountSwitcher {
            program: file.display().to_string(),
            timeout: Duration::from_secs(10),
        };
        (dir, switcher)
    }

    #[test]
    fn it_runs_claude_account_with_the_name() {
        let here = tempfile::tempdir().unwrap();
        let said = here.path().join("said");
        let (_keep, switcher) = program(&format!("echo \"$1 $2\" > '{}'", said.display()));
        assert_eq!(switcher.run(here.path(), "anthropic2"), Ok(()));
        assert_eq!(std::fs::read_to_string(&said).unwrap().trim(), "--claude-account anthropic2");
    }

    #[test]
    fn a_failed_run_says_why() {
        let here = tempfile::tempdir().unwrap();
        let (_keep, switcher) = program("echo 'no Claude account work' >&2; exit 1");
        assert_eq!(switcher.run(here.path(), "work"), Err("no Claude account work".into()));
        let (_keep, silent) = program("exit 3");
        let got = silent.run(here.path(), "work").unwrap_err();
        assert!(got.contains("3"), "{got}");
        let missing = CommandAccountSwitcher {
            program: here.path().join("none").display().to_string(),
            timeout: Duration::from_secs(1),
        };
        assert!(missing.run(here.path(), "work").unwrap_err().starts_with("can't run"));
    }

    #[test]
    fn the_switcher_answers_off_the_callers_thread() {
        let here = tempfile::tempdir().unwrap();
        let (_keep, mut switcher) = program("exit 0");
        let (tx, rx) = std::sync::mpsc::channel();
        switcher.switch(
            here.path().to_path_buf(),
            "default".into(),
            Box::new(move |result| tx.send(result).unwrap()),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Ok(()));
    }
}
