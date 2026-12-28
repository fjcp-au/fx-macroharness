//! `prepare-cold` (133819): before a quit or restart that loads a new prompt
//! prefix, the agents compact while their caches are warm.
//!
//! A client asks (`prepare-cold`; never an agent's line, which the harness
//! does not act on). The harness reads the installed build's prefix hashes
//! (`fx-microharness --prompt-hashes`) and asks every live MICA that offers
//! the feature, at most `cold_at_once` at a time: the next is asked as one
//! answers. A MICA says `compacting`, then `compacted` or `failed`, or
//! `skipped` with why. The harness sends every client the progress, waits for
//! the ones still compacting no longer than `cold_wait`, then answers the
//! clients that asked with the counts, logs them and audits them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use microprotocol::cold::{PrefixHashes, PrepareColdState, HELLO_FEATURE_PREPARE_COLD};
use microprotocol::ui_events::Request as AgentRequest;

use super::*;

/// the log line's name
const EVENT: &str = "prepare-cold";

/// the reason given for a skip whose MICA named none
const UNSAID: &str = "unspecified";

/// the compaction under way, and which MICAs offer it
#[derive(Default)]
pub(super) struct Cold {
    /// agent sessions whose `hello` offers `prepare-cold`
    capable: BTreeSet<SessionId>,
    /// the one run at a time; a request while it goes joins it
    run: Option<Run>,
}

/// one `prepare-cold`, from the first request to its answer
struct Run {
    /// who asked, and is answered
    clients: Vec<ClientId>,
    /// the installed build's prefix hashes, sent to each agent
    hashes: PrefixHashes,
    /// agents to ask, as the ones asked answer
    queue: VecDeque<SessionId>,
    /// agents asked, not yet compacted, skipped or failed
    active: BTreeSet<SessionId>,
    /// agents to be asked in all
    total: u32,
    /// agents that answered
    done: u32,
    compacted: u32,
    skipped: BTreeMap<String, u32>,
    failed: u32,
    /// agents whose MICA doesn't offer `prepare-cold`
    not_asked: u32,
    /// when the wait for the agents still compacting ends
    deadline: Instant,
}

impl Run {
    fn progress(&self) -> Outbound {
        Outbound::PrepareColdProgress {
            done: self.done,
            total: self.total,
        }
    }

    /// no agent is waiting to be asked, or to answer
    fn over(&self) -> bool {
        self.queue.is_empty() && self.active.is_empty()
    }
}

impl Hub {
    /// a client asks the agents to compact
    pub(super) fn cold_request(&mut self, client: ClientId) -> Handled {
        if let Some(run) = self.cold.run.as_mut() {
            if !run.clients.contains(&client) {
                run.clients.push(client);
            }
            let progress = run.progress();
            self.clients.send(client, progress);
            return Ok(());
        }
        tracing::info!("{EVENT}: asked by a client");
        let hashes = match self.prompt_hashes() {
            Ok(hashes) => hashes,
            Err(message) => {
                // 092008: an answer, never a bare error: the client waits for one, and
                // a quit that waits holds until its limit
                tracing::warn!("{EVENT}: {message}; no agent is asked");
                let not_asked = self.cold_agents();
                self.audit_prepare_cold(0, &BTreeMap::new(), 1, 0, not_asked);
                self.clients.send(
                    client,
                    Outbound::PrepareColdAnswer {
                        compacted: 0,
                        skipped: BTreeMap::new(),
                        failed: 1,
                        going: 0,
                        not_asked,
                    },
                );
                return Ok(());
            }
        };
        let mut asked = Vec::new();
        let mut not_asked = 0;
        for (id, live) in &self.sessions {
            // a file's view runs no agent; one stopping is about to compact nothing
            if live.kind != agent::KIND || live.viewing.is_some() || live.down.is_some() {
                continue;
            }
            if self.cold.capable.contains(id) {
                asked.push(id.clone());
            } else {
                not_asked += 1;
            }
        }
        let run = Run {
            clients: vec![client],
            hashes,
            total: u32::try_from(asked.len()).unwrap_or(u32::MAX),
            queue: asked.into(),
            active: BTreeSet::new(),
            done: 0,
            compacted: 0,
            skipped: BTreeMap::new(),
            failed: 0,
            not_asked,
            deadline: Instant::now() + self.settings.cold_wait,
        };
        self.cold.run = Some(run);
        self.cold_advance();
        Ok(())
    }

    /// the live agents a run would count (a file's view and a stopping agent are none)
    fn cold_agents(&self) -> u32 {
        let live = self
            .sessions
            .values()
            .filter(|live| live.kind == agent::KIND && live.viewing.is_none() && live.down.is_none())
            .count();
        u32::try_from(live).unwrap_or(u32::MAX)
    }

    /// the installed build's prefix hashes, as `--prompt-hashes` prints them
    fn prompt_hashes(&mut self) -> Result<PrefixHashes, String> {
        let mica = self.settings.mica.clone();
        let said = self
            .prompt_hashes
            .run(&mica, &[])
            .map_err(|why| format!("the installed prompt's hashes are not known: {why}"))?;
        let hashes: PrefixHashes = said
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(name, hash)| (name.trim().to_owned(), hash.trim().to_owned()))
            .filter(|(name, hash)| !name.is_empty() && !hash.is_empty())
            .collect();
        if hashes.is_empty() {
            return Err(format!("{mica} --prompt-hashes printed no hashes"));
        }
        Ok(hashes)
    }

    /// asks the next agents, as many as are free; then the run's progress,
    /// or its answer when none is left
    fn cold_advance(&mut self) {
        let Some(mut run) = self.cold.run.take() else {
            return;
        };
        while run.active.len() < self.settings.cold_at_once.max(1) {
            let Some(session) = run.queue.pop_front() else {
                break;
            };
            if !self.sessions.contains_key(&session) {
                run.total = run.total.saturating_sub(1);
                continue;
            }
            tracing::info!("{EVENT}: asking {session}");
            self.tell_agent(
                &session,
                &AgentRequest::PrepareCold {
                    hashes: run.hashes.clone(),
                },
            );
            run.active.insert(session);
        }
        if run.over() {
            self.cold_answer(run, false);
            return;
        }
        self.clients.send_all(&run.progress());
        self.cold.run = Some(run);
    }

    /// the clients that asked are answered, the counts logged and audited
    fn cold_answer(&mut self, run: Run, timed_out: bool) {
        let going = u32::try_from(run.active.len() + run.queue.len()).unwrap_or(u32::MAX);
        let answer = Outbound::PrepareColdAnswer {
            compacted: run.compacted,
            skipped: run.skipped.clone(),
            failed: run.failed,
            going,
            not_asked: run.not_asked,
        };
        let skipped: u32 = run.skipped.values().sum();
        tracing::info!(
            "{EVENT}: {} compacted, {skipped} skipped, {} failed, {going} still going{}, {} not asked",
            run.compacted,
            run.failed,
            if timed_out { " (the wait ended)" } else { "" },
            run.not_asked
        );
        self.audit_prepare_cold(
            run.compacted,
            &run.skipped,
            run.failed,
            going,
            run.not_asked,
        );
        self.clients.send_each(&run.clients, &answer);
    }

    /// a MICA's line: its `hello` says whether it takes `prepare-cold`, and
    /// its `prepare-cold-result` is the harness's, out of the stream; whether
    /// the line was taken
    pub(super) fn cold_take(&mut self, session: &str, payload: &Value) -> bool {
        let text = |field: &str| payload.get(field).and_then(Value::as_str).unwrap_or("");
        match text("type") {
            "hello" => {
                let offers = payload
                    .get("features")
                    .and_then(Value::as_array)
                    .is_some_and(|features| {
                        features
                            .iter()
                            .any(|feature| feature.as_str() == Some(HELLO_FEATURE_PREPARE_COLD))
                    });
                if offers {
                    self.cold.capable.insert(session.into());
                } else {
                    self.cold.capable.remove(session);
                }
                false
            }
            "prepare-cold-result" => {
                self.cold_result(session, text("state"), text("reason"));
                true
            }
            _ => false,
        }
    }

    /// where an agent's compaction is
    fn cold_result(&mut self, session: &str, state: &str, reason: &str) {
        let Some(run) = self.cold.run.as_mut() else {
            return;
        };
        if !run.active.contains(session) {
            return;
        }
        tracing::info!("{EVENT}: {session} says {state} {reason}");
        let state: Option<PrepareColdState> = serde_json::from_value(Value::from(state)).ok();
        match state {
            Some(PrepareColdState::Compacted) => run.compacted += 1,
            Some(PrepareColdState::Failed) => run.failed += 1,
            Some(PrepareColdState::Skipped) => {
                let reason = if reason.is_empty() { UNSAID } else { reason };
                *run.skipped.entry(reason.to_owned()).or_default() += 1;
            }
            // still compacting: its slot stays taken; a state not known, the same
            Some(PrepareColdState::Compacting | PrepareColdState::Unknown) | None => return,
        }
        run.active.remove(session);
        run.done += 1;
        self.cold_advance();
    }

    /// a session is gone: an agent asked and not answered has failed, one not
    /// yet asked is no longer to be
    pub(super) fn cold_gone(&mut self, session: &str) {
        self.cold.capable.remove(session);
        let Some(run) = self.cold.run.as_mut() else {
            return;
        };
        if run.active.remove(session) {
            run.failed += 1;
            run.done += 1;
        } else if let Some(at) = run.queue.iter().position(|queued| queued == session) {
            run.queue.remove(at);
            run.total = run.total.saturating_sub(1);
        } else {
            return;
        }
        self.cold_advance();
    }

    /// the wait for the agents still compacting is over
    pub(super) fn cold_tick(&mut self, now: Instant) {
        if self
            .cold
            .run
            .as_ref()
            .is_some_and(|run| run.deadline <= now)
        {
            let run = self.cold.run.take().expect("just found");
            self.cold_answer(run, true);
        }
    }

    /// when the wait ends
    pub(super) fn cold_deadline(&self) -> Option<Instant> {
        self.cold.run.as_ref().map(|run| run.deadline)
    }
}
