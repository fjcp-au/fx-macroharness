//! Declared processes (docs/protocol.md, "Declared processes"): the
//! long-running curated scripts a microspace names in its
//! `.microspace/services.toml`, which the harness runs as its children and
//! lists in the `processes` broadcast ([`crate::wire::Outbound`]). Only maha
//! sends it and only fx-scopekit reads it, so it lives here, not in
//! fx-microprotocol (the suite's design repo's
//! `docs/2026-12-02-app-owned-processes-design.md`).

use serde::{Deserialize, Serialize};

/// the `hello` feature that says this harness sends `processes`
pub const FEATURE: &str = "processes";
/// the `hello` feature for `process-stop` and `process-start`
pub const CONTROL_FEATURE: &str = "process-control";

/// where a declared process is at
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessState {
    /// this harness runs it
    Running,
    /// it exited, and this harness starts it again after the backoff
    Restarting,
    /// it exited too often: this harness tries it again every 10 minutes
    Failed,
    /// another harness of the macrospace runs it (it holds the lock)
    Elsewhere,
    /// a client stopped it (`process-stop`): it stays stopped, with no
    /// restart or retry, until a client sends `process-start`
    Stopped,
    /// a state this reader doesn't know, from a newer harness: read, never
    /// sent
    #[serde(other)]
    Unknown,
}

/// one declared process
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRow {
    /// its name in the declaration
    pub name: String,
    /// its label, the declaration's `title`: sent only when it has one; an
    /// app shows `name` without it (item 231716)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// the microspace that declares it, its location as `browse` gives it
    pub microspace: String,
    pub state: ProcessState,
    /// its process id, while this harness runs it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// its log file, absolute: its stdout and stderr, appended
    pub log: String,
}

#[cfg(test)]
mod tests;
