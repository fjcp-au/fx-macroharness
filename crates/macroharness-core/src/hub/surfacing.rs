//! What the hub surfaces from the audit log that answers no ask (mitp 6.9.0
//! `docs/audit-log.md`, "Alerts"): pushes for alerts and crashes, each
//! recorded as a `notification` `alerted`, and the `access` `refused`
//! entries the network listener's 401s gather into.
//!
//! - **Whose:** the keeper hands the hub every new entry it surfaces (an
//!   alert, a crash, a new or changed or `notify` script run, a `notify`
//!   web read), by any writer; the hub surfaces only those whose
//!   `microspace` is under its own root, so two windows never push one
//!   entry twice
//! - **An alert** (`audit::is_alert`: an `audit` `break`, an `access`
//!   `refused`, a `sandbox` `denied` with `fence`, or with `detail`
//!   `read-cap`: "A hit the hour's cap on web reads: docs.rs refused") is
//!   pushed to every phone,
//!   category `question` (no actions), and written as `alerted` `what`
//!   `alert`, `about` its `seq`, `pushed` the phones it went to (0 with
//!   pushes off). An `access` `refused` is pushed at most once in ten
//!   minutes; one held back is not pushed, and writes no `alerted`. A
//!   fence alert is gathered as a crash is (below), so an agent looping on
//!   the audit log is one push a minute, not one a call ("arch/x reached
//!   for the audit log, 12 times"). A break is pushed at once: each is
//!   written once, and they are capped
//! - **A crash** (`agent` `ended` `crashed`) is pushed at once when no
//!   crash went in the last minute; those that come within that minute are
//!   gathered into one push when it ends ("A and B crashed"), each with its
//!   `alerted` `what` `crash`
//! - **A script run** the keeper surfaced (mitp 6.14.0: new, changed,
//!   helpers changed, or `notify`; its `why` added by the keeper) is gated
//!   as a crash is, by a gate of its own (`scripts`), category `question`:
//!   "X changed: first run by A", "X's helpers changed: first run by A",
//!   "New script: X, run by A", "X run by A"; gathered, "Changed scripts:
//!   a, b" ("Scripts run: a, b" when every one is a `notify` run); each
//!   writes its `alerted` `what` `script` with `script` and `why`
//! - **A web read** (mitp 7.6.0: a `sandbox` `reported` with `notify`, a
//!   read off the allow list in `notify` mode) is gated per agent, each by
//!   a gate of its own, category `question`: "Web read: news.example
//!   (arch/x)"; gathered, "Web reads: a.org, b.org (arch/x)", each host
//!   once; each writes its `alerted` `what` `web-read`
//! - **A push's custom part** is the harness's (`harness_custom`) plus
//!   `audit`: `{"seq": N, "what": "alert"|"crash"|"script"|"web-read"}`,
//!   the entry it is about,
//!   so the app can open the Audit trail at that row; its collapse id is
//!   `audit-<seq>`
//! - **A refusal** (the listener's 401, on `/v1/stream` or `/v1/request`
//!   alone: any other path is a 404 before the token is checked, so a
//!   tokenless reach check is never one) is gathered per remote address (the
//!   peer's IP, no port) over one minute, from its first: one `access`
//!   `refused` with `remote`, the first refused request's `path` with its
//!   query string and fragment stripped in code (a client may send a token
//!   as a query parameter), and `count`. The bearer token is never kept.
//!   Past `REMOTES` addresses gathering at once, the rest gather into one
//!   `remote` `other`, so the count stays true

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use macroharness_push::Message;
use macroharness_sessions::audit::{is_crash, is_notify_read};
use microprotocol_util::audit::{
    self as log, cap_text, DETAIL_READ_CAP, EVENT_ALERTED, EVENT_REFUSED, KIND_ACCESS,
    KIND_NOTIFICATION, KIND_SANDBOX, WHAT_SCRIPT, WHAT_WEB_READ, WHY_CHANGED, WHY_HELPERS_CHANGED,
    WHY_NEW, WHY_NOTIFY,
};

use super::auditing::fields;
use super::push::QUESTION_CATEGORY;
use super::Hub;

/// the least time between two pushes of a refused access
const REFUSED_EVERY: Duration = Duration::from_secs(600);
/// the most remotes whose refusals gather at once; beyond them, a new
/// remote's refusals gather as `OTHER` until a minute ends
const REMOTES: usize = 64;
/// the remote the refusals past `REMOTES` gather under
pub(super) const OTHER: &str = "other";

/// one remote's refusals in its minute
#[derive(Debug)]
struct Refusals {
    start: Instant,
    count: u64,
    path: String,
}

/// a surfaced script run: the script's name, and why it was surfaced
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScriptRun {
    pub(super) script: String,
    pub(super) why: String,
}

/// one entry a gate holds: its `seq`, the name its push gives (the agent's;
/// a script's for a script run; the host for a web read), and the script
/// run's own
type Held = (u64, String, Option<ScriptRun>);

/// the entries held behind the last push of their sort (a crash, a fence
/// alert, a script run), till its minute ends
#[derive(Debug)]
struct Gate {
    until: Instant,
    held: Vec<Held>,
}

/// hold an entry behind an open gate (true), or open one till `until` and
/// let it through (false: push it now)
fn hold(gate: &mut Option<Gate>, held: Held, until: Instant) -> bool {
    if let Some(gate) = gate.as_mut() {
        gate.held.push(held);
        return true;
    }
    *gate = Some(Gate {
        until,
        held: Vec::new(),
    });
    false
}

/// a gate whose minute is over by `now`: what it held, when anything (the
/// gathered push then holds the next minute's in turn); an empty one closes
fn due(gate: &mut Option<Gate>, now: Instant, minute: Duration) -> Option<Vec<Held>> {
    if !gate.as_ref().is_some_and(|g| g.until <= now) {
        return None;
    }
    let held = gate.take()?.held;
    if held.is_empty() {
        return None;
    }
    *gate = Some(Gate {
        until: now + minute,
        held: Vec::new(),
    });
    Some(held)
}

/// what surfacing keeps between entries
#[derive(Debug)]
pub(super) struct Surfacing {
    /// how long a crash's push holds the next ones, and a remote's
    /// refusals gather (`Settings::gather`: a minute)
    minute: Duration,
    refusals: BTreeMap<String, Refusals>,
    refused_pushed: Option<Instant>,
    crashes: Option<Gate>,
    fences: Option<Gate>,
    scripts: Option<Gate>,
    /// each agent's web reads, by its name
    reads: BTreeMap<String, Option<Gate>>,
}

impl Surfacing {
    /// gathering over `minute`
    pub(super) fn gathering(minute: Duration) -> Self {
        Self {
            minute,
            refusals: BTreeMap::new(),
            refused_pushed: None,
            crashes: None,
            fences: None,
            scripts: None,
            reads: BTreeMap::new(),
        }
    }

    /// when the first remote's minute, the crashes', the fence alerts', the
    /// script runs' or an agent's web reads' ends
    pub(super) fn deadline(&self) -> Option<Instant> {
        let refused = self.refusals.values().map(|r| r.start + self.minute).min();
        let gates = [&self.crashes, &self.fences, &self.scripts]
            .into_iter()
            .chain(self.reads.values())
            .filter_map(|gate| gate.as_ref().map(|g| g.until));
        refused.into_iter().chain(gates).min()
    }

    /// the agents whose web reads' minute is over by `now`: each one's name
    /// and what its gate held; a gate that closes is dropped
    fn reads_due(&mut self, now: Instant) -> Vec<(String, Vec<Held>)> {
        let minute = self.minute;
        let mut out = Vec::new();
        for (agent, gate) in &mut self.reads {
            if let Some(held) = due(gate, now, minute) {
                out.push((agent.clone(), held));
            }
        }
        self.reads.retain(|_, gate| gate.is_some());
        out
    }

    /// whether an `access` `refused` alert may be pushed at `now`: none in
    /// the `REFUSED_EVERY` before; true marks it pushed
    fn refused_may_push(&mut self, now: Instant) -> bool {
        let recent = self
            .refused_pushed
            .is_some_and(|at| now.duration_since(at) < REFUSED_EVERY);
        if !recent {
            self.refused_pushed = Some(now);
        }
        !recent
    }

    /// one refusal from `remote` for `path` (gathered, `path` stripped)
    pub(super) fn refused(&mut self, remote: &str, path: &str, now: Instant) {
        let mut remote = remote_ip(remote);
        if !self.refusals.contains_key(&remote) && self.refusals.len() >= REMOTES {
            remote = OTHER.to_owned();
        }
        self.refusals
            .entry(remote)
            .or_insert_with(|| Refusals {
                start: now,
                count: 0,
                path: bare_path(path),
            })
            .count += 1;
    }

    /// the remotes whose minute is over by `now`, taken out: (`remote`,
    /// `path`, `count`)
    fn refusals_due(&mut self, now: Instant) -> Vec<(String, String, u64)> {
        let over: Vec<String> = self
            .refusals
            .iter()
            .filter(|(_, r)| now.duration_since(r.start) >= self.minute)
            .map(|(remote, _)| remote.clone())
            .collect();
        over.into_iter()
            .filter_map(|remote| {
                let r = self.refusals.remove(&remote)?;
                Some((remote, r.path, r.count))
            })
            .collect()
    }
}

/// a request's path as an `access` `refused` keeps it: no query string, no
/// fragment, no control characters, capped
pub(super) fn bare_path(path: &str) -> String {
    let bare = path.split(['?', '#']).next().unwrap_or_default();
    let line: String = bare.chars().filter(|c| !c.is_control()).collect();
    cap_text(&line)
}

/// a peer's address without its port (`192.168.1.5:50123` is
/// `192.168.1.5`, `[fe80::1]:50123` is `fe80::1`), so one remote's
/// connections gather
pub(super) fn remote_ip(remote: &str) -> String {
    match remote.parse::<std::net::SocketAddr>() {
        Ok(addr) => addr.ip().to_string(),
        Err(_) => cap_text(remote),
    }
}

/// an alert's push text
pub(super) fn alert_text(entry: &Value) -> String {
    let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
    let agent = || {
        let agent = text("agent");
        if agent.is_empty() {
            "An agent".to_owned()
        } else {
            agent.to_owned()
        }
    };
    let line = match text("kind") {
        KIND_ACCESS => {
            let count = entry.get("count").and_then(Value::as_u64).unwrap_or(1);
            let times = if count == 1 {
                String::new()
            } else {
                format!(" ({count} times)")
            };
            format!("Refused remote access from {}{times}", text("remote"))
        }
        KIND_SANDBOX if text("detail") == DETAIL_READ_CAP => format!(
            "{} hit the hour's cap on web reads: {} refused",
            agent(),
            text("target_host")
        ),
        KIND_SANDBOX => format!(
            "{} reached for the audit log: the sandbox refused it",
            agent()
        ),
        "audit" => "The audit log doesn't verify: a break in the chain".to_owned(),
        _ => "An alert in the audit log".to_owned(),
    };
    cap_text(&line)
}

/// names as a push lists them: "a", "a and b", "a, b and c"
fn listed(names: &[String]) -> String {
    match names {
        [] => "An agent".to_owned(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// a crash push's text: one agent's, or the gathered ones'
pub(super) fn crash_text(names: &[String]) -> String {
    cap_text(&format!("{} crashed", listed(names)))
}

/// a gathered fence push's text: each agent once, in the order they
/// reached, and how many times in all
pub(super) fn fence_text(names: &[String]) -> String {
    let mut agents: Vec<String> = Vec::new();
    for name in names {
        if !agents.contains(name) {
            agents.push(name.clone());
        }
    }
    let line = match names.len() {
        1 => format!(
            "{} reached for the audit log: the sandbox refused it",
            listed(&agents)
        ),
        n => format!("{} reached for the audit log, {n} times", listed(&agents)),
    };
    cap_text(&line)
}

/// one script run's push text, by why it was surfaced
pub(super) fn script_text(script: &str, why: &str, agent: &str) -> String {
    let line = match why {
        WHY_NEW => format!("New script: {script}, run by {agent}"),
        WHY_CHANGED => format!("{script} changed: first run by {agent}"),
        WHY_HELPERS_CHANGED => format!("{script}'s helpers changed: first run by {agent}"),
        _ => format!("{script} run by {agent}"),
    };
    cap_text(&line)
}

/// the gathered script runs' push text: each script once, in order
pub(super) fn scripts_text(held: &[(String, String)]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for (script, _) in held {
        if !names.contains(&script.as_str()) {
            names.push(script);
        }
    }
    let lead = if held.iter().all(|(_, why)| why == WHY_NOTIFY) {
        "Scripts run"
    } else {
        "Changed scripts"
    };
    cap_text(&format!("{lead}: {}", names.join(", ")))
}

/// one agent's web reads' push text: each host once, in order
pub(super) fn reads_text(hosts: &[String], agent: &str) -> String {
    let mut names: Vec<&str> = Vec::new();
    for host in hosts {
        if !names.contains(&host.as_str()) {
            names.push(host);
        }
    }
    let lead = if names.len() == 1 { "Web read" } else { "Web reads" };
    cap_text(&format!("{lead}: {} ({agent})", names.join(", ")))
}

/// the agent an entry is about, as its push names it
fn agent_name(entry: &Value) -> String {
    ["agent", "conversation"]
        .iter()
        .filter_map(|key| entry.get(*key).and_then(Value::as_str))
        .find(|name| !name.is_empty())
        .unwrap_or("An agent")
        .to_owned()
}

impl Hub {
    /// the listener refused a request (a 401): gathered for its minute
    pub(super) fn access_refused(&mut self, remote: &str, path: &str, now: Instant) {
        if self.audit.is_on() {
            self.surfacing.refused(remote, path, now);
        }
    }

    /// the minutes over: an `access` `refused` per remote, and the crashes
    /// and fence alerts gathered behind the last push of each
    pub(super) fn surfacing_tick(&mut self, now: Instant) {
        for (remote, path, count) in self.surfacing.refusals_due(now) {
            self.audit.append(
                self.harness_who(),
                KIND_ACCESS,
                fields(vec![
                    ("event", json!(EVENT_REFUSED)),
                    ("remote", json!(remote)),
                    ("path", json!(path)),
                    ("count", json!(count)),
                ]),
            );
        }
        let minute = self.surfacing.minute;
        let names = |held: &[Held]| -> Vec<String> {
            held.iter().map(|(_, name, _)| name.clone()).collect()
        };
        if let Some(held) = due(&mut self.surfacing.crashes, now, minute) {
            self.push_gathered(&held, crash_text(&names(&held)), "crash");
        }
        if let Some(held) = due(&mut self.surfacing.fences, now, minute) {
            self.push_gathered(&held, fence_text(&names(&held)), "alert");
        }
        if let Some(held) = due(&mut self.surfacing.scripts, now, minute) {
            let runs: Vec<(String, String)> = held
                .iter()
                .filter_map(|(_, _, run)| run.as_ref().map(|r| (r.script.clone(), r.why.clone())))
                .collect();
            self.push_gathered(&held, scripts_text(&runs), WHAT_SCRIPT);
        }
        for (agent, held) in self.surfacing.reads_due(now) {
            self.push_gathered(&held, reads_text(&names(&held), &agent), WHAT_WEB_READ);
        }
    }

    /// one push for the entries a gate held, then an `alerted` for each
    fn push_gathered(&mut self, held: &[Held], text: String, what: &str) {
        let pushed = self.surface_push(text, held[0].0, what);
        for (seq, _, run) in held {
            self.audit_alerted(what, *seq, pushed, run.as_ref());
        }
    }

    /// a new entry the keeper surfaced: pushed, if it
    /// is this harness's
    pub(super) fn surfaced(&mut self, entry: &Value, now: Instant) {
        if !self.is_ours(entry) {
            return;
        }
        let Some(seq) = entry.get("seq").and_then(Value::as_u64) else {
            return;
        };
        if log::is_alert(entry) {
            if entry["kind"] == KIND_ACCESS && !self.surfacing.refused_may_push(now) {
                return;
            }
            let until = now + self.surfacing.minute;
            if entry["kind"] == KIND_SANDBOX
                && entry["detail"] != DETAIL_READ_CAP
                && hold(&mut self.surfacing.fences, (seq, agent_name(entry), None), until)
            {
                return;
            }
            let pushed = self.surface_push(alert_text(entry), seq, "alert");
            self.audit_alerted("alert", seq, pushed, None);
        } else if is_crash(entry) {
            let name = agent_name(entry);
            let until = now + self.surfacing.minute;
            if hold(&mut self.surfacing.crashes, (seq, name.clone(), None), until) {
                return;
            }
            let pushed = self.surface_push(crash_text(&[name]), seq, "crash");
            self.audit_alerted("crash", seq, pushed, None);
        } else if let Some(run) = script_run(entry) {
            let until = now + self.surfacing.minute;
            let held = (seq, run.script.clone(), Some(run.clone()));
            if hold(&mut self.surfacing.scripts, held, until) {
                return;
            }
            let text = script_text(&run.script, &run.why, &agent_name(entry));
            let pushed = self.surface_push(text, seq, WHAT_SCRIPT);
            self.audit_alerted(WHAT_SCRIPT, seq, pushed, Some(&run));
        } else if is_notify_read(entry) {
            let agent = agent_name(entry);
            let host = entry["target_host"].as_str().unwrap_or("a host").to_owned();
            let until = now + self.surfacing.minute;
            let gate = self.surfacing.reads.entry(agent.clone()).or_default();
            if hold(gate, (seq, host.clone(), None), until) {
                return;
            }
            let pushed = self.surface_push(reads_text(&[host], &agent), seq, WHAT_WEB_READ);
            self.audit_alerted(WHAT_WEB_READ, seq, pushed, None);
        }
    }

    /// whether an entry is by this harness's macrospace: its `microspace`
    /// under the root. A harness whose root lies inside another running
    /// harness's would push such an entry twice, once from each; the
    /// layout has no such nesting today
    fn is_ours(&self, entry: &Value) -> bool {
        !self.settings.anonymous
            && entry
                .get("microspace")
                .and_then(Value::as_str)
                .is_some_and(|dir| Path::new(dir).starts_with(&self.settings.root))
    }

    /// one push to every phone about the entry `seq`; how many it went to
    fn surface_push(&mut self, text: String, seq: u64, what: &str) -> usize {
        let pushed = if self.pusher.is_some() {
            self.devices.len()
        } else {
            0
        };
        let mut custom = self.harness_custom();
        custom["audit"] = json!({ "seq": seq, "what": what });
        let message = Message::Alert {
            text,
            collapse_id: format!("audit-{seq}"),
            category: Some(QUESTION_CATEGORY.to_owned()),
        };
        self.push_all(&message, &custom, None);
        pushed
    }

    /// `notification` `alerted`: a push about the entry `seq` (with the
    /// script and why, for a script run)
    fn audit_alerted(&self, what: &str, seq: u64, pushed: usize, run: Option<&ScriptRun>) {
        let mut pairs = vec![
            ("event", json!(EVENT_ALERTED)),
            ("what", json!(what)),
            ("about", json!(seq)),
            ("pushed", json!(pushed)),
        ];
        if let Some(run) = run {
            pairs.push(("script", json!(run.script)));
            pairs.push(("why", json!(run.why)));
        }
        self.audit.append(self.harness_who(), KIND_NOTIFICATION, fields(pairs));
    }
}

/// a `script-run` the keeper surfaced: its name and the `why` it added
fn script_run(entry: &Value) -> Option<ScriptRun> {
    if entry["kind"] != "script-run" {
        return None;
    }
    let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(ScriptRun {
        script: text("script")?,
        why: text("why")?,
    })
}

#[cfg(test)]
mod tests;
