//! A `queue` request goes ahead of other clients' waiting lines (175626)
//!
//! - **Why:** text sent from a composer while the agent is busy must show in the transcript at once; a
//!   slow line from another client (a rescan, a listing) ahead of it in the channel delays its answer
//! - **What:** before each turn the hub reads what is waiting in its channel; a waiting `queue` line is
//!   handled first when everything ahead of it is a line of another client
//! - **One reader:** the run loop and the shutdown wait both read through `next_message`, so nothing
//!   read ahead is left behind in `waiting`
//! - **Order kept:** never ahead of an earlier message of its own client, nor of any message that is not
//!   a client line (a connect, a session's output), so a client's own lines stay in order

use super::{Hub, HubMsg};
use std::collections::VecDeque;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

/// the request kinds that go ahead
const URGENT: &[&str] = &["queue"];

/// the position in `waiting` of the message to handle first: an urgent line with only other clients'
/// lines before it, else the front (`None` when nothing waits)
pub(super) fn first(waiting: &VecDeque<HubMsg>) -> Option<usize> {
    if waiting.len() < 2 {
        return (!waiting.is_empty()).then_some(0);
    }
    for (at, msg) in waiting.iter().enumerate() {
        let HubMsg::Line { client, line, .. } = msg else {
            // a message that is not a client line stays in its place
            return Some(0);
        };
        if is_urgent(line) {
            // the first urgent line decides: a later one never goes ahead of it
            let own_earlier = waiting
                .iter()
                .take(at)
                .any(|before| matches!(before, HubMsg::Line { client: other, .. } if other == client));
            return Some(if own_earlier { 0 } else { at });
        }
    }
    Some(0)
}

fn is_urgent(line: &str) -> bool {
    // the cheap test first: most lines are not a queue request
    line.contains("\"queue\"") && URGENT.contains(&super::slow::request_kind(line).as_str())
}

impl Hub {
    /// the next message to handle: what waits in the channel is read, an urgent line goes first,
    /// and with nothing waiting the hub waits up to `wait`
    pub(super) fn next_message(&mut self, wait: Duration) -> Result<HubMsg, RecvTimeoutError> {
        if self.waiting.is_empty() {
            self.waiting.push_back(self.rx.recv_timeout(wait)?);
        }
        while let Ok(more) = self.rx.try_recv() {
            self.waiting.push_back(more);
        }
        let at = first(&self.waiting).unwrap_or(0);
        Ok(self.waiting.remove(at).expect("an index of a waiting message"))
    }
}
