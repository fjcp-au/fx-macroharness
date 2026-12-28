//! Switching an inactive agent to its microspace's emergency provider, or
//! back: the harness never writes an agent's files itself. MICA's own
//! `fx-microharness --emergency-on|--emergency-off --agent TARGET --by WHO
//! --json`, run in the microspace, takes the agent's lock and switches it
//! (fx-microprotocol's `docs/emergency-provider.md`). An active agent is
//! switched by its own session instead (`hub::emergency`).
//!
//! - **The answer:** one line on standard output, the agent's result (an
//!   `AgentResult`); exit 0 switched or already, 1 left as it was, 2 a usage
//!   error, 5 a live session holds the agent (it went live meanwhile)
//! - **An older MICA** has no such flag: a run that gives no result and
//!   isn't a plain refusal (exit 1) is `refused`, "update MICA", never
//!   `switched`
//! - **`Switcher`:** what runs it; `CommandSwitcher` runs MICA's command

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use microprotocol::emergency_provider::{AgentResult, Outcome};

use crate::convo_rename::{captured, Failed};

/// the detail of an agent whose MICA can't be asked to switch it
pub const UPDATE_MICA: &str = "its MICA can't switch an inactive agent: update MICA";

/// what a switch calls when it is over
pub type SwitchDone = Box<dyn FnOnce(AgentResult) + Send>;

/// what switches an inactive agent, in a microspace
pub trait Switcher: Send {
    /// switch `target` (a stamp or a directory name) on (`on`) or back, for
    /// `by`, off the caller's thread (the hub's), then call `done`
    fn switch(
        &mut self,
        microspace: PathBuf,
        target: String,
        on: bool,
        by: String,
        done: SwitchDone,
    );
}

/// `fx-microharness --emergency-on|--emergency-off --agent TARGET --by WHO
/// --json`, in the microspace
pub struct CommandSwitcher {
    pub program: String,
    /// how long the command may run before it is killed
    pub timeout: Duration,
}

impl CommandSwitcher {
    pub const PROGRAM: &str = "fx-microharness";
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    /// the exit code of an agent left as it was
    pub const LEFT: i32 = 1;
    /// the exit code of an agent another live session holds
    pub const LOCKED: i32 = 5;

    /// run the command here, waiting for it up to the timeout
    pub fn run(&self, microspace: &Path, target: &str, on: bool, by: &str) -> AgentResult {
        let flag = if on {
            "--emergency-on"
        } else {
            "--emergency-off"
        };
        let args = [flag, "--agent", target, "--by", by, "--json"];
        match captured(&self.program, &args, microspace, self.timeout) {
            Ok(ran) => outcome(target, ran.code, &ran.stdout, &ran.stderr),
            Err(Failed::Spawn(err)) => result(
                target,
                Outcome::Refused,
                format!("can't run {}: {err}", self.program),
            ),
            Err(Failed::Timeout) => result(
                target,
                Outcome::NotSwitched,
                format!(
                    "{} took more than {} s: the switch may still be made",
                    self.program,
                    self.timeout.as_secs_f32()
                ),
            ),
            Err(Failed::Wait(err)) => result(
                target,
                Outcome::NotSwitched,
                format!("can't wait for {}: {err}", self.program),
            ),
        }
    }
}

fn result(agent: &str, outcome: Outcome, detail: String) -> AgentResult {
    AgentResult {
        agent: agent.to_owned(),
        outcome,
        detail,
        ..Default::default()
    }
}

/// what a run means (`code`: none for a signal): its result line when it
/// gave one; an agent a live session holds is `not-switched`; no result
/// at all is a plain refusal (exit 1, its standard error) or an older MICA
pub fn outcome(target: &str, code: Option<i32>, stdout: &str, stderr: &str) -> AgentResult {
    let line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty());
    let parsed = line.and_then(|line| serde_json::from_str::<AgentResult>(line).ok());
    match (parsed, code) {
        (Some(mut found), Some(CommandSwitcher::LOCKED)) => {
            found.outcome = Outcome::NotSwitched;
            if found.detail.is_empty() {
                found.detail = "a session runs this agent".into();
            }
            found
        }
        (Some(found), _) => found,
        (None, Some(CommandSwitcher::LEFT)) => {
            let detail = match stderr.trim() {
                "" => "not switched".to_owned(),
                said => said.to_owned(),
            };
            result(target, Outcome::NotSwitched, detail)
        }
        (None, Some(CommandSwitcher::LOCKED)) => result(
            target,
            Outcome::NotSwitched,
            "a session runs this agent".into(),
        ),
        (None, _) => result(target, Outcome::Refused, UPDATE_MICA.into()),
    }
}

impl Default for CommandSwitcher {
    fn default() -> Self {
        let installed = crate::installed::installed_program(Self::PROGRAM);
        Self {
            program: installed
                .map_or_else(|| Self::PROGRAM.into(), |path| path.display().to_string()),
            timeout: Self::TIMEOUT,
        }
    }
}

impl Switcher for CommandSwitcher {
    fn switch(
        &mut self,
        microspace: PathBuf,
        target: String,
        on: bool,
        by: String,
        done: SwitchDone,
    ) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || done(this.run(&microspace, &target, on, &by)));
    }
}

#[cfg(test)]
mod tests;
