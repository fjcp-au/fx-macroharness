//! Agent lines (item 022606, the tool surface: fx-microprotocol's
//! `docs/tool-surface.md`, "The agent lines" and "maha's allowed list"): a
//! folder agent's MICA, under a harness that offers each line's feature,
//! sends a maha request as a line of its own, answered by one `tool-answer`
//! (`docs/protocol.md`, "Agent lines").
//!
//! - **The lines:** `microspaces`, `make-microspace`, `pause` (one agent, or
//!   `idle` for every other agent of a microspace), `unpause`, `nominate`,
//!   `relink`, `repair`, `mover-deliver`, `mover-restart`, `resume-go`,
//!   `restart-agent` (051354: a child at once; any other agent only with
//!   `approved`, which only MICA's own channel can write, after the human's y/N),
//!   `archive-conversation` (232635: `hub::archive_line`, answered when the
//!   archive is over)
//! - **As a client's:** each is made the wire request it names and handled
//!   as a front end's is, through a proxy client per session that no
//!   broadcast reaches; its reply (or error) is the answer
//! - **The checks,** besides the request's own: agents are named as for a
//!   stop (`CODE/NAME`, or `NAME` in the caller's microspace); `nominate`
//!   only in the caller's own microspace; a `make-microspace` folder never
//!   a `.macrospace`, and not a microspace already
//! - **Refused and recorded:** every other wire request from an agent
//!   (`decide`, `stop`, `input`, `share`, ...), answered `ok: false` and
//!   audited as `agent-line-refused`

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};

use microprotocol_util::audit::KIND_HARNESS;
use microprotocol_util::workdir;
use serde::Deserialize;
use serde_json::{json, Value};

use super::starting::microspace_of;
use super::{auditing, Hub};
use macroharness_sessions::{agent, mover};
use macroharness_wire::kind::ClientId;
use macroharness_wire::walked;
use macroharness_wire::wire::{Outbound, Request, SessionId};

/// the answer's type
pub(super) const ANSWER: &str = "tool-answer";

/// the harness features, one per line, offered beside `start-agent`
pub(super) const FEATURES: &[&str] = &[
    "line-microspaces",
    "line-make-microspace",
    "line-pause",
    "line-unpause",
    "line-nominate",
    "line-relink",
    "line-repair",
    "line-mover-deliver",
    "line-mover-restart",
    "line-resume-go",
    "line-restart-agent",
    "line-archive-conversation",
];

/// the lines taken here
const LINES: &[&str] = &[
    "microspaces",
    "make-microspace",
    "pause",
    "unpause",
    "nominate",
    "relink",
    "repair",
    "mover-deliver",
    "mover-restart",
    "resume-go",
    "restart-agent",
    "archive-conversation",
];

/// the first proxy client's id: far above any real client's
const FIRST_PROXY: ClientId = 1 << 62;

/// a client no one is: what an idle pause's own pauses reply to
const SINK: ClientId = ClientId::MAX;

/// the proxies, by the agent session they answer
#[derive(Default)]
pub(super) struct AgentLines {
    proxies: BTreeMap<SessionId, Proxy>,
    next: u64,
}

/// a session's proxy client: its replies, and the `req`s still owed (each
/// with its line's type)
struct Proxy {
    client: ClientId,
    rx: Receiver<Outbound>,
    pending: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Line {
    Microspaces {
        #[serde(default)]
        req: String,
    },
    MakeMicrospace {
        #[serde(default)]
        req: String,
        location: String,
        #[serde(default)]
        address: Option<String>,
    },
    Pause {
        #[serde(default)]
        req: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        idle: bool,
        #[serde(default)]
        microspace: Option<String>,
    },
    Unpause {
        #[serde(default)]
        req: String,
        agent: String,
    },
    Nominate {
        #[serde(default)]
        req: String,
        #[serde(default)]
        agent: Option<String>,
    },
    Relink {
        #[serde(default)]
        req: String,
        agent: String,
        path: String,
        #[serde(default)]
        replace: bool,
    },
    Repair {
        #[serde(default)]
        req: String,
        agent: String,
    },
    MoverDeliver {
        #[serde(default)]
        req: String,
    },
    MoverRestart {
        #[serde(default)]
        req: String,
    },
    ResumeGo {
        #[serde(default)]
        req: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        all: bool,
    },
    RestartAgent {
        #[serde(default)]
        req: String,
        agent: String,
        #[serde(default)]
        reason: Option<String>,
        /// restart a child even while its shells run commands
        #[serde(default)]
        force: bool,
        /// The human said yes to the y/N (miha writes it, after asking)
        #[serde(default)]
        approved: bool,
    },
    ArchiveConversation {
        #[serde(default)]
        req: String,
        #[serde(default)]
        agent: String,
    },
}

/// a restart the line allows: the session, and what its record needs
struct Restart {
    target: SessionId,
    location: String,
    stamp: String,
    address: String,
    why: &'static str,
}

/// what `restart-agent` came to
enum Restarting {
    /// restart this session now
    Now(Restart),
    /// not a child, and not approved: the commands a restart would stop
    NeedsApproval(Vec<String>),
}

/// the caller: its session, its microspace and stamp, and its `CODE/STAMP`
struct Caller {
    session: SessionId,
    home: (String, String),
    by: String,
}

/// whether a path names a `.macrospace` anywhere along it
fn names_macrospace(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|part| part.eq_ignore_ascii_case(".macrospace"))
}

impl Hub {
    /// an agent's line from the allowed list, or a wire request it may not
    /// make; whether the line was either
    pub(super) fn agent_lines_take(&mut self, session: &str, payload: &Value) -> bool {
        let Some(kind) = payload.get("type").and_then(Value::as_str) else {
            return false;
        };
        let kind = kind.to_owned();
        let req = payload
            .get("req")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if LINES.contains(&kind.as_str()) {
            match serde_json::from_value::<Line>(payload.clone()) {
                Ok(line) => self.agent_line(session, &kind, line),
                Err(error) => self.answer(
                    session,
                    &req,
                    &kind,
                    Err(format!("a {kind} line this harness can't read: {error}")),
                ),
            }
            return true;
        }
        let request = match serde_json::from_value::<Request>(payload.clone()) {
            Ok(_) => true,
            Err(error) => !error.to_string().starts_with("unknown variant"),
        };
        if !request {
            return false;
        }
        self.audit_line_refused(session, &kind);
        self.answer(
            session,
            &req,
            &kind,
            Err(format!("maha takes no {kind} line from an agent")),
        );
        true
    }

    fn agent_line(&mut self, session: &str, kind: &str, line: Line) {
        let Some(caller) = self.caller(session) else {
            let req = match &line {
                Line::Microspaces { req }
                | Line::MakeMicrospace { req, .. }
                | Line::Pause { req, .. }
                | Line::Unpause { req, .. }
                | Line::Nominate { req, .. }
                | Line::Relink { req, .. }
                | Line::Repair { req, .. }
                | Line::ResumeGo { req, .. }
                | Line::RestartAgent { req, .. }
                | Line::ArchiveConversation { req, .. }
                | Line::MoverDeliver { req }
                | Line::MoverRestart { req } => req.clone(),
            };
            let detail = "this session has no agent stamp yet".to_owned();
            return self.answer(session, &req, kind, Err(detail));
        };
        let (req, made) = match line {
            Line::Microspaces { req } => {
                let request = Request::Microspaces { req: Some(req.clone()) };
                (req, Ok(request))
            }
            Line::MakeMicrospace {
                req,
                location,
                address,
            } => {
                let made = self.make_line(&location).map(|location| Request::MakeMicrospace {
                    req: Some(req.clone()),
                    location,
                    address,
                });
                (req, made)
            }
            Line::Pause {
                req,
                idle: true,
                microspace,
                ..
            } => {
                let answer = self.pause_idle(&caller, microspace.as_deref());
                return self.answer(session, &req, kind, answer);
            }
            Line::Pause { req, agent, .. } => {
                let made = match agent {
                    None => Ok(caller.session.clone()),
                    Some(agent) => self.running_agent(&caller, &agent).map(|(session, ..)| session),
                }
                .map(|session| Request::Pause {
                    req: Some(req.clone()),
                    session,
                });
                (req, made)
            }
            Line::Unpause { req, agent } => {
                let made = self
                    .running_agent(&caller, &agent)
                    .map(|(session, ..)| Request::Unpause {
                        req: Some(req.clone()),
                        session,
                        // an agent's wake never lifts a stop: only the human's
                        lift_stop: false,
                    });
                (req, made)
            }
            Line::Nominate { req, agent } => {
                let made = self.nominate_line(&caller, agent.as_deref()).map(
                    |(location, conversation)| Request::Nominate {
                        req: Some(req.clone()),
                        location,
                        conversation,
                    },
                );
                (req, made)
            }
            Line::Relink {
                req,
                agent,
                path,
                replace,
            } => {
                let made = self
                    .agent_named(&agent, Some(&caller.home))
                    .map(|(location, stamp, _)| Request::Relink {
                        req: Some(req.clone()),
                        conversation: stamp,
                        location,
                        path,
                        replace,
                    });
                (req, made)
            }
            Line::Repair { req, agent } => {
                let made = self
                    .agent_named(&agent, Some(&caller.home))
                    .map(|(location, stamp, _)| Request::Repair {
                        req: Some(req.clone()),
                        conversation: stamp,
                        location,
                    });
                (req, made)
            }
            Line::MoverDeliver { req } => {
                let answer = self.mover_line(r#"{"type":"collect-deliver"}"#, "delivers now");
                // the mail that waits unhandled is nudged now (000032)
                if answer.is_ok() {
                    self.mail_deliver_asked();
                }
                return self.answer(session, &req, kind, answer);
            }
            Line::MoverRestart { req } => {
                let answer = self.mover_line(r#"{"type":"restart"}"#, "restarts");
                return self.answer(session, &req, kind, answer);
            }
            Line::ResumeGo { req, agent, all } => {
                let answer = self.resume_go_line(session, &caller, agent.as_deref(), all);
                return self.answer(session, &req, kind, answer);
            }
            Line::ArchiveConversation { req, agent } => {
                // answered when the archive is over, or at once if refused
                if let Err(detail) =
                    self.archive_line(session, &caller.home, &caller.by, &req, &agent)
                {
                    self.answer(session, &req, kind, Err(detail));
                }
                return;
            }
            Line::RestartAgent {
                req,
                agent,
                reason,
                force,
                approved,
            } => match self.restart_line(&caller, &agent, force, approved)
            {
                Ok(Restarting::Now(restart)) => {
                    let request = Request::RestartAgent {
                        req: Some(req.clone()),
                        session: restart.target.clone(),
                        // an agent's restart never lifts a stop: only the human's
                        lift_stop: false,
                    };
                    let client = self.proxy(session);
                    if let Some(proxy) = self.agent_lines.proxies.get_mut(session) {
                        proxy.pending.insert(req, kind.to_owned());
                    }
                    self.request(client, request);
                    // recorded after the restart is taken, so the note
                    // is owed to the new session, not the one being cut
                    self.restart_recorded(session, &caller, &restart, reason.as_deref());
                    return;
                }
                Ok(Restarting::NeedsApproval(running)) => {
                    return self.answer_needs_approval(session, &req, kind, &running);
                }
                Err(detail) => (req, Err(detail)),
            },
        };
        match made {
            Ok(request) => {
                let client = self.proxy(session);
                if let Some(proxy) = self.agent_lines.proxies.get_mut(session) {
                    proxy.pending.insert(req, kind.to_owned());
                }
                self.request(client, request);
            }
            Err(detail) => self.answer(session, &req, kind, Err(detail)),
        }
    }

    /// the asking session's microspace, stamp and `CODE/STAMP`
    fn caller(&self, session: &str) -> Option<Caller> {
        let live = self.sessions.get(session)?;
        let home = microspace_of(live);
        let stamp = self.stamp_of(session)?;
        let by = format!("{}/{stamp}", self.code_of(&home));
        Some(Caller {
            session: session.to_owned(),
            home: (home, stamp),
            by,
        })
    }

    /// an agent named as for a stop, running in this harness: its session,
    /// its microspace and its address
    fn running_agent(
        &self,
        caller: &Caller,
        agent: &str,
    ) -> Result<(SessionId, String, String), String> {
        let (location, stamp, address) = self.agent_named(agent, Some(&caller.home))?;
        let session = self
            .session_on(&location, &stamp)
            .ok_or_else(|| format!("{address} isn't running in this harness"))?;
        Ok((session, location, address))
    }

    /// `nominate`'s location and conversation: the caller's own microspace
    /// only
    fn nominate_line(
        &self,
        caller: &Caller,
        agent: Option<&str>,
    ) -> Result<(String, String), String> {
        let (location, stamp, address) = match agent {
            None => (caller.home.0.clone(), caller.home.1.clone(), String::new()),
            Some(agent) => self.agent_named(agent, Some(&caller.home))?,
        };
        if location != caller.home.0 {
            return Err(format!(
                "{address} is in another microspace: an agent nominates only in its own"
            ));
        }
        Ok((location, stamp))
    }

    /// `make-microspace`'s location, within the macrospace: never a
    /// `.macrospace`, never a microspace already (the request's own checks
    /// see to the rest: inside, no symlink, not inside a microspace)
    fn make_line(&self, location: &str) -> Result<String, String> {
        if names_macrospace(location) {
            return Err(format!("{location:?} is a .macrospace: never a microspace"));
        }
        // the root is a start folder; below it, no link is followed
        let root = walked::root(&self.settings.root)
            .map_or_else(|_| self.settings.root.clone(), |dir| dir.path().to_path_buf());
        // the fallback only names the location, to place it under the root:
        // nothing is opened through it, and every open walks again
        let real = |path: &Path| walked::real(path).unwrap_or_else(|_| path.to_path_buf());
        let normal = if Path::new(location).is_absolute() {
            workdir::relative(&root, &real(Path::new(location)))
        } else {
            workdir::normalise(location)
        }
        .ok_or_else(|| format!("location {location:?} is not a folder within the macrospace"))?;
        let dir = workdir::resolve(&self.settings.root, &normal);
        if walked::kind(&dir.join(".microspace")).is_ok() {
            return Err(format!("{normal} is a microspace already"));
        }
        Ok(normal)
    }

    /// `pause` with `idle`: every other agent of the microspace (the
    /// caller's, or the one with that code) that is idle at its prompt
    fn pause_idle(&mut self, caller: &Caller, microspace: Option<&str>) -> Result<Answered, String> {
        let location = match microspace {
            None => caller.home.0.clone(),
            Some(code) => match self.location_of_code(code) {
                Some(location) => location,
                None => self.location_shown_as(code)?,
            },
        };
        let others: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(id, live)| {
                live.kind == agent::KIND && microspace_of(live) == location && **id != caller.session
            })
            .map(|(id, _)| id.clone())
            .collect();
        let (mut paused, mut awake) = (Vec::new(), Vec::new());
        for session in others {
            let address = self
                .stamp_of(&session)
                .map(|stamp| self.address_of(&caller.session, &location, &stamp))
                .unwrap_or_else(|| session.clone());
            match self.pause(SINK, None, session) {
                Ok(()) => paused.push(address),
                Err(out) => {
                    let why = serde_json::to_value(&out)
                        .ok()
                        .and_then(|value| value["message"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                    awake.push(json!({"agent": address, "why": why}));
                }
            }
        }
        let detail = format!(
            "{} going to sleep, {} left awake",
            paused.len(),
            awake.len()
        );
        Ok((detail, json!({"paused": paused, "awake": awake})))
    }

    /// `resume-go` (040059): exactly one of `agent` and `all`, as the human's go
    /// from an app is; one `harness` audit entry says who asked
    fn resume_go_line(
        &mut self,
        session: &str,
        caller: &Caller,
        agent: Option<&str>,
        all: bool,
    ) -> Result<Answered, String> {
        let named = match (agent, all) {
            (Some(agent), false) => {
                let (location, stamp, address) = self.agent_named(agent, Some(&caller.home))?;
                Some((location, stamp, address))
            }
            (None, true) => None,
            _ => return Err("resume-go takes an agent, or all: true, and not both".into()),
        };
        let answer = self.resume_line(
            named
                .as_ref()
                .map(|(location, stamp, address)| (location.as_str(), stamp.as_str(), address.as_str())),
        );
        if let Some(who) = self.audit_who(session) {
            let target = named.as_ref().map(|(_, _, address)| address.clone());
            self.audit.append(
                who,
                KIND_HARNESS,
                auditing::fields(vec![
                    ("event", json!("resume-go")),
                    ("target", json!(target)),
                    ("all", json!(all)),
                    ("by", json!(caller.by)),
                    ("via", json!("agent")),
                    ("ok", json!(answer.is_ok())),
                ]),
            );
        }
        answer
    }

    /// `restart-agent` (051354): the target must run here and not be the
    /// caller; a child (its `starter` is the caller's `CODE/STAMP`) restarts
    /// at once, unless a shell of it runs a command and `force` is off; any
    /// other needs `approved`; one audit entry and a note to the target
    /// say who restarted it
    fn restart_line(
        &mut self,
        caller: &Caller,
        agent: &str,
        force: bool,
        approved: bool,
    ) -> Result<Restarting, String> {
        let (target, location, address) = self.running_agent(caller, agent).map_err(|detail| {
            tracing::info!("restart-agent by {}: {detail}", caller.by);
            format!("{detail}: mail starts it")
        })?;
        if target == caller.session {
            return Err("leave out `agent` to restart yourself".into());
        }
        let stamp = self.stamp_of(&target).unwrap_or_default();
        let child = self.starter_of(&location, &stamp).as_deref() == Some(caller.by.as_str());
        let running = self.running_commands(&target);
        let why = if child {
            if !running.is_empty() && !force {
                tracing::info!("restart-agent of {address} by {}: refused, shells run commands", caller.by);
                return Err(format!(
                    "{address} has running commands that a restart stops ({}): \
                     send force: true to restart it anyway",
                    running.join("; ")
                ));
            }
            "child"
        } else if approved {
            "approved"
        } else {
            tracing::info!("restart-agent of {address} by {}: needs the human's approval", caller.by);
            return Ok(Restarting::NeedsApproval(running));
        };
        tracing::info!("restart-agent of {address} by {}: restarted ({why})", caller.by);
        Ok(Restarting::Now(Restart {
            target,
            location,
            stamp,
            address,
            why,
        }))
    }

    /// the audit entry and the owed note of a restart taken
    fn restart_recorded(
        &mut self,
        session: &str,
        caller: &Caller,
        restart: &Restart,
        reason: Option<&str>,
    ) {
        let Restart { location, stamp, address, why, .. } = restart;
        if let Some(who) = self.audit_who(session) {
            self.audit.append(
                who,
                KIND_HARNESS,
                auditing::fields(vec![
                    ("event", json!("agent-restart")),
                    ("by", json!(caller.by)),
                    ("target", json!(address)),
                    ("why", json!(why)),
                    ("reason", json!(reason)),
                    ("via", json!("agent")),
                ]),
            );
        }
        let at = microprotocol_util::clock::LocalTime::now().ymd_hms_offset();
        let by = self.address_of(session, &caller.home.0, &caller.home.1);
        let why_text = reason.map_or_else(String::new, |reason| format!(": {reason}"));
        self.run_note_owed(
            (location.clone(), stamp.clone()),
            format!("restarted by {by} at {at}{why_text}"),
        );
    }

    /// the starter (`CODE/STAMP`, as written when it was started) of the
    /// conversation `stamp` of the microspace at `location`
    fn starter_of(&self, location: &str, stamp: &str) -> Option<String> {
        let (_, dir) = self.locate(location).ok()?;
        let convos = self.convos(location, &dir);
        macroharness_spaces::agents::fields_in(&convos, stamp).starter
    }

    /// the commands the shells of an agent session run now, as
    /// `name: text` (the summary's `shells` carries no `resume` mark, so a
    /// `resume` shell's command is named too: a restart does stop it)
    fn running_commands(&self, session: &str) -> Vec<String> {
        let Some(shells) = self.sessions.get(session).and_then(|live| live.shells.as_ref()) else {
            return Vec::new();
        };
        shells
            .summary()
            .into_iter()
            .filter(|shell| shell.busy)
            .map(|shell| {
                let name = shell.label.unwrap_or(shell.name);
                let text = shell.command.map_or_else(|| "a command".to_owned(), |c| c.text);
                format!("{name}: {text}")
            })
            .collect()
    }

    /// `restart-agent`'s answer for a non-child: not done, `needs: approval`
    fn answer_needs_approval(&mut self, session: &str, req: &str, kind: &str, running: &[String]) {
        let line = json!({
            "type": ANSWER, "req": req, "line": kind, "ok": false,
            "detail": "not your child: restarting it needs the human's approval",
            "result": {"needs": "approval", "running": running},
        });
        self.tell_agent_line(session, ANSWER, line.to_string());
    }

    /// a line to the mail mover
    fn mover_line(&mut self, line: &str, does: &str) -> Result<Answered, String> {
        let Some(session) = self.running(mover::KIND) else {
            return Err("no mail mover runs".into());
        };
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err("no mail mover runs".into());
        };
        live.instance.send(line.to_owned());
        Ok((format!("the mail mover {does}"), Value::Null))
    }

    /// the session's proxy client, made on first use
    fn proxy(&mut self, session: &str) -> ClientId {
        if let Some(proxy) = self.agent_lines.proxies.get(session) {
            return proxy.client;
        }
        let client = FIRST_PROXY + self.agent_lines.next;
        self.agent_lines.next += 1;
        let (tx, rx) = mpsc::channel();
        self.clients.1.insert(client, tx);
        self.agent_lines.proxies.insert(
            session.to_owned(),
            Proxy {
                client,
                rx,
                pending: BTreeMap::new(),
            },
        );
        client
    }

    /// the proxies' replies answered, the rest dropped; a gone session's
    /// proxy dropped too
    pub(super) fn agent_answers(&mut self) {
        let gone: Vec<SessionId> = self
            .agent_lines
            .proxies
            .keys()
            .filter(|session| !self.sessions.contains_key(*session))
            .cloned()
            .collect();
        for session in gone {
            if let Some(proxy) = self.agent_lines.proxies.remove(&session) {
                self.clients.1.remove(&proxy.client);
            }
        }
        let mut answers = Vec::new();
        for (session, proxy) in &mut self.agent_lines.proxies {
            while let Ok(out) = proxy.rx.try_recv() {
                let Some(req) = out.req().map(str::to_owned) else {
                    continue;
                };
                if let Some(kind) = proxy.pending.remove(&req) {
                    answers.push((session.clone(), req, kind, out));
                }
            }
        }
        for (session, req, kind, out) in answers {
            let value = serde_json::to_value(&out).unwrap_or_default();
            let kind_of = value["type"].as_str().unwrap_or_default().to_owned();
            let detail = value["message"]
                .as_str()
                .map_or_else(|| kind_of.clone(), str::to_owned);
            let failed = matches!(
                kind_of.as_str(),
                "error" | "scratch-refused" | "browse-refused"
            );
            let answer = if failed { Err(detail) } else { Ok((detail, value)) };
            self.answer(&session, &req, &kind, answer);
        }
    }

    /// the line's one answer
    pub(super) fn answer(
        &mut self,
        session: &str,
        req: &str,
        kind: &str,
        answer: Result<Answered, String>,
    ) {
        let line = match answer {
            Ok((detail, result)) => json!({
                "type": ANSWER, "req": req, "line": kind, "ok": true,
                "detail": detail, "result": result,
            }),
            Err(detail) => json!({
                "type": ANSWER, "req": req, "line": kind, "ok": false, "detail": detail,
            }),
        };
        self.tell_agent_line(session, ANSWER, line.to_string());
    }

    /// a wire request an agent may not make, in the audit trail
    fn audit_line_refused(&self, session: &str, kind: &str) {
        let Some(who) = self.audit_who(session) else {
            return;
        };
        let by = self.caller(session).map(|caller| caller.by);
        self.audit.append(
            who,
            KIND_HARNESS,
            auditing::fields(vec![
                ("event", json!("agent-line-refused")),
                ("line", json!(kind)),
                ("by", json!(by)),
                ("via", json!("agent")),
            ]),
        );
    }
}

/// an answer that went well: its `detail` and its `result`
type Answered = (String, Value);
