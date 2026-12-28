//! The catch-up trace: how each watcher that attaches to an agent is caught
//! up (its replay asked for, the replay's end, the open gate given), as info
//! lines of the harness's log with the target `catch-up`, so a phone stuck on
//! "Starting…" can be traced after the fact
//!
//! - **Each line** names the session (`-` for none), then the event
//! - **The old file** (`macroharness/catch-up.log`, which a harness before
//!   these lines wrote) is moved into the logs' folder once, with the rest of
//!   the old files (`macroharness_wire::log::move_old`)
//! - **Nothing is written** where no log is set up (tests, library users)

/// one event of a session's: an info line naming the session
pub fn note(session: &str, event: &str) {
    let session = if session.is_empty() { "-" } else { session };
    tracing::info!(target: "catch-up", "{session} {event}");
}
