//! Agents starting agents (the design is the suite's design repo's
//! `docs/agent-starting-design.md`, the wire microprotocol's
//! `docs/agent-starting.md`): a folder agent's MICA, under a harness that
//! offers the `start-agent` feature, sends
//!
//! - **`start-agent`:** a new agent in its own microspace or another of the
//!   macrospace, answered by `agent-started` (the new agent's address and
//!   session) or `start-refused` (a reason, MICA's own text where it has one,
//!   and the microspace's active agents when it is full)
//! - **`list-agents`:** the microspace's agents, answered by `agents`: the
//!   active ones, then the inactive (120156), newest first, with the status
//!   the apps' tree shows them (`off_status`), since an inactive agent holds
//!   its name too; `all` lists every known microspace's, grouped by
//!   microspace in code order;
//!   a named microspace that isn't one is answered `start-refused`
//!   (`unknown-microspace`, its `detail` the known ones alone: MICA's own
//!   words name what was asked)
//! - **The known microspaces:** those with a microbox in the mover's report,
//!   those with a session of this harness, and the caller's own; a scratch
//!   microspace only when it is the caller's own
//!
//! Every `req` gets one answer, and no client sees either line.
//!
//! - **The cap** is `Settings::agent_cap` agents active in a microspace (the
//!   config's `agents-per-microspace`, 99 by default), attached to a file
//!   or not (a file's view runs no agent), counted from the locks by pid
//!   (`macroharness_spaces::agents`), and this harness's own agent sessions
//!   that don't hold their lock yet; only an agent's start is refused, never
//!   a client's `start`, a mail-started resume or a restart
//! - **The new agent** is an ordinary agent session with no watcher (as one
//!   started for mail): MICA starts a new conversation with `--name`, the
//!   pin, `--starter CODE/STAMP` and `--role` (`agent::launch`)
//! - **Up:** the start is answered once its MICA announces the conversation;
//!   a MICA that exits first, or says nothing for `start_timeout`, is
//!   answered `start-refused` (`bad-provider` or `bad-model` when its own
//!   words say so)
//! - **The task** is held on the new session and sent as its first `line`
//!   (origin `agent`) at its first `prompt` (`hub::idle`); a restart carries
//!   it over
//! - **The record:** the audit trail's `agent` `started` entry, once it's up

use std::path::PathBuf;
use std::time::Instant;

use microprotocol::agents::{
    AgentEntry, AgentState, AgentStatus, Role, StartRefusal, SummaryFields,
};
use microprotocol::file_session::About;
use microprotocol::ui_events::{Event as Line, Request};
use microprotocol_util::audit::Who;
use microprotocol_util::workdir;
use serde_json::{json, Value};

use super::{ClientId, Hub, Outbound, Spawned};

/// the `microspace` that asks `list-agents` for the whole macrospace; it
/// wins over a microspace of that code
const ALL: &str = "all";
use macroharness_sessions::agent;
use macroharness_spaces::agents::{self, Active};
use macroharness_spaces::roles;
use macroharness_spaces::conversations;
use macroharness_wire::wire::{EndReason, SessionId};

/// the most of an agent's own words kept as a refusal's `detail`
const DETAIL_CAP: usize = 600;

/// an agent started for another, not yet up
pub(super) struct Starting {
    /// who asked, and its `req`
    caller: Caller,
    req: String,
    /// the asked name's slug: a pending start holds it too
    slug: String,
    /// the microspace the new agent runs in: its location and directory
    location: String,
    dir: PathBuf,
    /// the asking agent's `CODE/NAME`, for the record
    starter: String,
    provider: String,
    model: String,
    role: Role,
    task: String,
    /// what its MICA has said on stderr so far
    stderr: String,
    /// when it is given up on
    deadline: Instant,
}

/// who asked for a start: an agent's session, or the queue tool's client
pub(super) enum Caller {
    Agent(SessionId),
    Queue(ClientId),
}

/// the starter the queue tool's agents name, after the microspace's code
const QUEUE_STARTER: &str = "queue-tool";

/// the fields of a `start-agent` or `queue-start`
struct Asked {
    req: String,
    microspace: Option<String>,
    name: String,
    provider: String,
    model: String,
    role: Role,
    task: String,
    /// the tier to pin, from a MICA that knows tiers (it sends the pair too)
    tier: Option<String>,
    /// the new agent's home, checked by the launch as a `cwd` is
    home: Option<String>,
}

impl Hub {
    /// an agent's `start-agent` or `list-agents`, answered here; whether the
    /// line was one
    pub(super) fn agents_take(&mut self, session: &str, payload: &Value) -> bool {
        let kind = payload.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("start-agent" | "list-agents")) {
            return false;
        }
        let req = payload
            .get("req")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match serde_json::from_value::<Line>(payload.clone()) {
            Ok(Line::StartAgent {
                req,
                microspace,
                name,
                provider,
                model,
                role,
                task,
                tier,
                home,
            }) => self.start_agent(
                session,
                Asked {
                    req,
                    microspace,
                    name,
                    provider,
                    model,
                    role,
                    task,
                    tier,
                    home,
                },
            ),
            Ok(Line::ListAgents { req, microspace }) => {
                self.list_agents(session, req, microspace.as_deref());
            }
            _ if kind == Some("start-agent") => self.refuse_start(
                session,
                &req,
                StartRefusal::Other,
                "a start-agent line this harness can't read".into(),
                Vec::new(),
            ),
            _ => self.tell_agent(
                session,
                &Request::Agents {
                    req,
                    agents: vec![],
                },
            ),
        }
        true
    }

    /// a line for the session's agent (a file's view runs none)
    pub(super) fn tell_agent(&mut self, session: &str, request: &Request) {
        // the request's type only: never its content
        let kind = serde_json::to_value(request)
            .ok()
            .and_then(|value| value.get("type").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        let line = serde_json::to_string(request).expect("a request is JSON");
        self.tell_agent_line(session, &kind, line);
    }

    /// a line, already JSON, for the session's agent, as `tell_agent`;
    /// `kind` (its type) is all that an error names
    pub(super) fn tell_agent_line(&mut self, session: &str, kind: &str, line: String) {
        let Some(live) = self.sessions.get_mut(session) else {
            tracing::warn!("a {kind} for {session} dropped: the session is gone");
            return;
        };
        if live.viewing.is_some() {
            tracing::warn!("a {kind} for {session} dropped: a file's view runs no agent");
            return;
        }
        live.instance.send(line);
    }

    /// a refusal for whoever asked: an agent's `start-refused` line, or the
    /// queue tool's `start-refused` reply
    fn refuse_to(
        &mut self,
        caller: &Caller,
        req: &str,
        reason: StartRefusal,
        detail: String,
        active: Vec<AgentEntry>,
    ) {
        match caller {
            Caller::Agent(session) => self.refuse_start(session, req, reason, detail, active),
            Caller::Queue(client) => self.clients.send(
                *client,
                Outbound::StartRefused {
                    req: Some(req.to_owned()).filter(|req| !req.is_empty()),
                    reason,
                    detail,
                    active,
                },
            ),
        }
    }

    fn refuse_start(
        &mut self,
        session: &str,
        req: &str,
        reason: StartRefusal,
        detail: String,
        active: Vec<AgentEntry>,
    ) {
        let request = Request::StartRefused {
            req: req.into(),
            reason,
            detail,
            active,
        };
        self.tell_agent(session, &request);
    }

    /// an agent's `start-agent`: its caller's part (its own microspace, its
    /// conversation) here, the rest in `begin_start`
    fn start_agent(&mut self, session: &str, asked: Asked) {
        let Some(caller) = self.sessions.get(session) else {
            return;
        };
        let own = microspace_of(caller);
        let stamp = self.stamp_of(session);
        self.begin_start(Caller::Agent(session.into()), own, stamp, asked);
    }

    /// the queue tool's `queue-start` (from a loopback client alone): a
    /// start as an agent's, with the queue tool as its caller and its starter
    #[allow(clippy::too_many_arguments)]
    pub(super) fn queue_start(
        &mut self,
        client: ClientId,
        req: Option<String>,
        microspace: Option<String>,
        name: String,
        provider: String,
        model: String,
        role: Role,
        task: String,
        tier: Option<String>,
        home: Option<String>,
    ) {
        let asked = Asked {
            req: req.unwrap_or_default(),
            microspace,
            name,
            provider,
            model,
            role,
            task,
            tier,
            home,
        };
        let caller = Caller::Queue(client);
        let local = self.clients.0.get(&client).is_some_and(|c| c.loopback);
        if !local {
            let detail = "queue-start is for the queue tool, from this Mac's loopback".into();
            return self.refuse_to(&caller, &asked.req, StartRefusal::NotOffered, detail, vec![]);
        }
        // no microspace of its own to default to
        if asked.microspace.as_deref().map(str::trim).unwrap_or_default().is_empty() {
            let detail = format!("queue-start needs a microspace; {}", self.known_ones(""));
            let req = asked.req.clone();
            return self.refuse_to(&caller, &req, StartRefusal::UnknownMicrospace, detail, vec![]);
        }
        self.begin_start(caller, String::new(), None, asked);
    }

    /// the start both callers share: the target microspace, the cap, the
    /// name, the role, the launch, the held task and the `Starting` entry;
    /// `own` is the caller's microspace (its default target), `stamp` its
    /// conversation (an agent's; the queue tool has none)
    fn begin_start(&mut self, caller: Caller, own: String, stamp: Option<String>, asked: Asked) {
        let req = asked.req.clone();
        // nothing starts while a Red Alert is on (090533)
        if self.red_alert_now(std::time::Instant::now()).is_some() {
            let detail = "a Red Alert is on: no agent starts until it ends".to_owned();
            return self.refuse_to(&caller, &req, StartRefusal::RedAlert, detail, vec![]);
        }
        if self.settings.anonymous {
            let detail = "an anonymous harness has no macrospace to start agents in";
            return self.refuse_to(&caller, &req, StartRefusal::NotOffered, detail.into(), vec![]);
        }
        let Some((location, dir)) = self.agent_target(&own, asked.microspace.as_deref()) else {
            let named = asked.microspace.as_deref().unwrap_or_default();
            let detail = format!(
                "no microspace {named:?} in this macrospace; {}",
                self.known_ones(&own)
            );
            return self.refuse_to(&caller, &req, StartRefusal::UnknownMicrospace, detail, vec![]);
        };
        let convos = conversations::directory(&dir);
        let (active, count) = self.timed("start_active_agents", |hub| hub.active_agents(&location, &dir));
        if count >= self.settings.agent_cap {
            let entries = self.entries_of(&location, &dir, &active);
            let detail = format!(
                "{location} has {count} agents active; the most is {}",
                self.settings.agent_cap
            );
            return self.refuse_to(&caller, &req, StartRefusal::MicrospaceFull, detail, entries);
        }
        let taken = self.timed("start_name_taken", |_| agents::name_taken(&convos, &asked.name));
        match taken {
            Some(true) => {
                let detail = self.name_taken_detail(&location, &convos, &active, &asked.name);
                return self.refuse_to(&caller, &req, StartRefusal::NameTaken, detail, vec![]);
            }
            None => {
                let detail = format!(
                    "{:?} has no letters or digits to name an agent by",
                    asked.name
                );
                return self.refuse_to(&caller, &req, StartRefusal::Other, detail, vec![]);
            }
            Some(false) => {}
        }
        // a start still pending holds its name too: its conversation isn't
        // on disk until its MICA announces it
        let slug = microharness_convos::names::slug(&asked.name);
        let pending = self
            .starting
            .values()
            .any(|other| other.location == location && other.slug == slug);
        if pending {
            let detail = format!("{slug} is taken by an agent that is starting");
            return self.refuse_to(&caller, &req, StartRefusal::NameTaken, detail, vec![]);
        }
        // the starter the new agent is told, and the record's: an agent's
        // `CODE/STAMP`; the queue tool's, `CODE/queue-tool` of the target
        let (starter_arg, starter) = match &caller {
            Caller::Agent(session) => {
                let Some(stamp) = stamp else {
                    let detail = "the asking agent has no conversation yet".into();
                    return self.refuse_to(&caller, &req, StartRefusal::Other, detail, vec![]);
                };
                (
                    format!("{}/{stamp}", self.code_of(&own)),
                    self.address_of(session, &own, &stamp),
                )
            }
            Caller::Queue(_) => {
                let starter = format!("{}/{QUEUE_STARTER}", self.code_of(&location));
                (starter.clone(), starter)
            }
        };
        // an empty role is the default, `other`, as the old enum read it
        let role = if asked.role.as_str().is_empty() { Role::default() } else { asked.role.clone() };
        if !role.is_folder_name() {
            let detail = format!(
                "{:?} is not a role name: ASCII letters, digits, '-' and '_', \
                 starting with a letter or digit, at most 64",
                role.as_str()
            );
            return self.refuse_to(&caller, &req, StartRefusal::Other, detail, vec![]);
        }
        // `other`, the default, is no role: nothing to look up; any other
        // role no level has a folder for would start an agent with no role
        // instructions, so it is refused, naming the roles there are (001219)
        if !role.is_other() {
            // a level's `[level] packages` folders count as part of it; a missing one refuses (050103)
            let levels = match roles::levels(&self.settings.user_config, Some(&self.settings.root), &dir) {
                Ok(levels) => levels,
                Err(detail) => return self.refuse_to(&caller, &req, StartRefusal::Other, detail, vec![]),
            };
            if let Some(detail) = roles::refusal(role.as_str(), &levels) {
                return self.refuse_to(&caller, &req, StartRefusal::Other, detail, vec![]);
            }
        }
        let mut payload = serde_json::Map::new();
        payload.insert("name".into(), asked.name.as_str().into());
        payload.insert("starter".into(), starter_arg.into());
        payload.insert(
            "role".into(),
            serde_json::to_value(&role).expect("a role is JSON"),
        );
        for (key, value) in [("provider", &asked.provider), ("model", &asked.model)] {
            if !value.is_empty() {
                payload.insert(key.into(), value.as_str().into());
            }
        }
        // only when asked for: the launch drops the pair for a tier, and
        // refuses a home outside the microspace
        for (key, value) in [("tier", &asked.tier), ("home", &asked.home)] {
            if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
                payload.insert(key.into(), value.into());
            }
        }
        let started = self.spawn_session(None, agent::KIND, &location, &Value::Object(payload));
        let new = match started {
            Ok(Spawned::New { session: new, .. }) => new,
            Ok(Spawned::Running(_)) => unreachable!("an agent session is always new"),
            Err(message) => {
                return self.refuse_to(&caller, &req, StartRefusal::Other, message, vec![]);
            }
        };
        self.sessions.get_mut(&new).expect("just spawned").held_task =
            Some(asked.task.clone()).filter(|task| !task.trim().is_empty());
        self.starting.insert(
            new.clone(),
            Starting {
                caller,
                req,
                location,
                dir,
                slug,
                starter,
                provider: asked.provider,
                model: asked.model,
                role,
                task: asked.task,
                stderr: String::new(),
                deadline: Instant::now() + self.settings.start_timeout,
            },
        );
        self.remember();
        self.announce_started(&new);
    }

    /// `list-agents`: the microspace's agents, the active then the inactive;
    /// `all`, every known microspace's. A named microspace that isn't one is
    /// refused `unknown-microspace`; the caller's own that isn't has none
    fn list_agents(&mut self, session: &str, req: String, asked: Option<&str>) {
        let Some(caller) = self.sessions.get(session) else {
            return;
        };
        let caller_location = microspace_of(caller);
        let asked = asked.map(str::trim).filter(|asked| !asked.is_empty());
        let targets = if asked == Some(ALL) {
            self.known_microspaces(&caller_location)
        } else {
            match (self.agent_target(&caller_location, asked), asked) {
                (Some(target), _) => vec![target],
                (None, None) => Vec::new(),
                (None, Some(_)) => {
                    // MICA's `list_refused` names what was asked itself
                    let detail = self.known_ones(&caller_location);
                    return self.refuse_start(
                        session,
                        &req,
                        StartRefusal::UnknownMicrospace,
                        detail,
                        vec![],
                    );
                }
            }
        };
        let mut entries = Vec::new();
        for (location, dir) in &targets {
            let (active, _) = self.active_agents(location, dir);
            entries.extend(self.entries_of(location, dir, &active));
            entries.extend(self.inactive_entries(location, dir, &active));
        }
        self.tell_agent(
            session,
            &Request::Agents {
                req,
                agents: entries,
            },
        );
    }

    /// the microspace a `start-agent` or `list-agents` names, as a location
    /// and its directory: a mail code, or a path (absolute, or within the
    /// macrospace's root); none, the caller's own. It must be a microspace
    fn agent_target(&self, own: &str, asked: Option<&str>) -> Option<(String, PathBuf)> {
        let location = match asked.map(str::trim).filter(|asked| !asked.is_empty()) {
            None => own.to_owned(),
            Some(asked) => self.location_of_code(asked).or_else(|| {
                if asked.starts_with('/') {
                    self.location_of(asked)
                } else {
                    workdir::normalise(asked)
                }
            })?,
        };
        self.microspace_at(&location)
    }

    /// a location and its directory, when it is a microspace
    fn microspace_at(&self, location: &str) -> Option<(String, PathBuf)> {
        let (location, dir) = self.locate(location).ok()?;
        macroharness_wire::walked::is_dir(&dir.join(".microspace")).then_some((location, dir))
    }

    /// every microspace this harness knows of, as `microspace_at` gives each,
    /// in the order of their codes: those with a microbox in the mover's
    /// report, those with a session here, and the caller's own. A scratch
    /// microspace is not in the macrospace: only the caller's own counts
    fn known_microspaces(&self, own: &str) -> Vec<(String, PathBuf)> {
        let own_target = self.microspace_at(own);
        let boxes = self
            .mail
            .inboxes
            .iter()
            .filter_map(|inbox| self.location_of(&inbox.path));
        let sessions = self.sessions.values().map(microspace_of);
        let mut known: Vec<(String, (String, PathBuf))> = Vec::new();
        for location in boxes.chain(sessions).chain([own.to_owned()]) {
            let Some(target) = self.microspace_at(&location) else {
                continue;
            };
            let is_own = own_target
                .as_ref()
                .is_some_and(|(own, _)| *own == target.0);
            if !is_own && self.scratch_microspace_of(&target.1).is_some() {
                continue;
            }
            if known.iter().all(|(_, (seen, _))| *seen != target.0) {
                known.push((self.code_of(&target.0), target));
            }
        }
        known.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| (a.1).0.cmp(&(b.1).0)));
        known.into_iter().map(|(_, target)| target).collect()
    }

    /// the known microspaces by code, for an `unknown-microspace`'s `detail`
    fn known_ones(&self, own: &str) -> String {
        let codes: Vec<String> = self
            .known_microspaces(own)
            .iter()
            .map(|(location, _)| self.code_of(location))
            .collect();
        format!(
            "the known ones: {}",
            if codes.is_empty() { "none".to_owned() } else { codes.join(", ") }
        )
    }

    /// the location of the microspace whose mail address is `code`
    pub(super) fn location_of_code(&self, code: &str) -> Option<String> {
        self.mail
            .inboxes
            .iter()
            .find(|inbox| inbox.address.as_deref() == Some(code))
            .and_then(|inbox| self.location_of(&inbox.path))
    }

    /// a microspace's mail address; failing that, its folder's name
    pub(super) fn code_of(&self, location: &str) -> String {
        self.mail
            .inboxes
            .iter()
            .filter(|inbox| self.location_of(&inbox.path).as_deref() == Some(location))
            .find_map(|inbox| inbox.address.clone())
            .unwrap_or_else(|| {
                location
                    .rsplit('/')
                    .find(|part| !part.is_empty() && *part != ".")
                    .unwrap_or("microspace")
                    .to_owned()
            })
    }

    /// the agent store of the microspace with mail address `code`
    pub(super) fn convos_of_code(&self, code: &str) -> Option<PathBuf> {
        let location = self.location_of_code(code)?;
        let (_, dir) = self.locate(&location).ok()?;
        Some(conversations::directory(&dir))
    }

    /// the session's conversation (its stamp), as MICA announced it; none
    /// for a file's view
    pub(super) fn stamp_of(&self, session: &str) -> Option<String> {
        let live = self.sessions.get(session)?;
        if live.viewing.is_some() {
            return None;
        }
        live.runtime
            .summary()
            .and_then(|summary| summary["conversation"].as_str().map(str::to_owned))
            .or_else(|| {
                live.conversation
                    .as_deref()
                    .map(conversations::stamp)
                    .map(str::to_owned)
            })
    }

    /// `CODE/NAME` of a conversation, by its stamp
    pub(super) fn address_of(&self, session: &str, location: &str, stamp: &str) -> String {
        let code = self.code_of(location);
        let convos = self
            .sessions
            .get(session)
            .and_then(|live| self.locate(&microspace_of(live)).ok())
            .map(|(_, dir)| conversations::directory(&dir));
        convos
            .and_then(|convos| agents::address_in(&convos, &code, stamp))
            .unwrap_or_else(|| format!("{code}/{stamp}"))
    }

    /// how the pacer pane names an agent (st-maha-1): its address when it
    /// has a name, else `CODE/` and its display name, never the stamp's time
    pub(super) fn shown_as(&self, session: &str, location: &str, stamp: &str) -> String {
        let unnamed = self
            .sessions
            .get(session)
            .and_then(|live| self.locate(&microspace_of(live)).ok())
            .and_then(|(_, dir)| conversations::entry_by_stamp(&conversations::directory(&dir), stamp))
            .filter(|entry| entry.name.as_deref().unwrap_or_default().is_empty());
        match unnamed {
            Some(entry) => format!("{}/{}", self.code_of(location), conversations::display_name(&entry)),
            None => self.address_of(session, location, stamp),
        }
    }

    /// a `name-taken` refusal's detail (134844): who holds the name, whether
    /// it is active (mail it) or inactive (mail wakes it), and the first
    /// free name of the same role; a file agent, which mail can't reach, by
    /// its file
    fn name_taken_detail(
        &self,
        location: &str,
        convos: &std::path::Path,
        active: &[Active],
        asked: &str,
    ) -> String {
        let code = self.code_of(location);
        let slug = microharness_convos::names::slug(asked);
        let holder = match agents::by_name(convos, asked) {
            None => format!("{code}/{slug}"),
            Some(entry) => match conversations::about_entry(&entry) {
                About::File { path, .. } => format!("a file agent on {path}"),
                About::Folder => {
                    let address = agents::address_in(convos, &code, &entry.stamp)
                        .unwrap_or_else(|| format!("{code}/{}", entry.short));
                    let live = active.iter().any(|holder| holder.stamp == entry.stamp)
                        || self.session_on(location, &entry.stamp).is_some();
                    match live {
                        true => format!("{address} (active: mail it the work)"),
                        false => format!("{address} (inactive: mail wakes it with its old context)"),
                    }
                }
            },
        };
        match agents::free_name(convos, asked) {
            Some(free) => format!("{slug} is taken by {holder}; {free} is free"),
            None => format!("{slug} is taken by {holder}"),
        }
    }

    /// a microspace's active agents, from its locks, and how many
    /// count against its cap: those and this harness's agent sessions that
    /// don't hold their lock yet
    pub(super) fn active_agents(
        &self,
        location: &str,
        dir: &std::path::Path,
    ) -> (Vec<Active>, usize) {
        let active = agents::active_in(&conversations::directory(dir));
        let unlocked = self
            .agents_in(location)
            .into_iter()
            .filter(|(_, live)| {
                // a file's view is no agent
                if live.viewing.is_some() {
                    return false;
                }
                let pid = live.instance.pid().and_then(|pid| i32::try_from(pid).ok());
                !active.iter().any(|holder| Some(holder.pid) == pid)
            })
            .count();
        let count = active.len() + unlocked;
        (active, count)
    }

    /// the wire's entries for a microspace's active agents; the state is
    /// known for those this harness runs, else `unknown`; the status is
    /// their summary's (`hub::status`), else `active-elsewhere`
    fn entries_of(
        &self,
        location: &str,
        dir: &std::path::Path,
        active: &[Active],
    ) -> Vec<AgentEntry> {
        let own = self.agents_in(location);
        active
            .iter()
            .map(|holder| {
                let session = own.iter().find(|(_, live)| {
                    live.instance.pid().and_then(|pid| i32::try_from(pid).ok()) == Some(holder.pid)
                });
                let summary = session
                    .and_then(|(_, live)| live.runtime.summary());
                let told = |field: &str| {
                    summary
                        .as_ref()
                        .and_then(|summary| summary[field].as_str().map(str::to_owned))
                };
                let mut entry = self.entry_of(location, dir, holder);
                if let Some(state) = told("state")
                    .and_then(|state| serde_json::from_value(json!(state)).ok())
                {
                    entry.state = state;
                }
                // as its summary says it (`hub::status`); no session here: a
                // MICA outside this harness holds the lock
                entry.status = match session
                    .and_then(|(id, live)| self.summary_of(id, live))
                    .or_else(|| summary.clone())
                {
                    Some(full) => serde_json::from_value(full["status"].clone()).ok(),
                    None => Some(AgentStatus::ActiveElsewhere),
                };
                if let Some(provider) = told("provider") {
                    entry.provider = provider;
                }
                // the usage limit this harness holds for it, if any
                entry.limit = session
                    .and_then(|(id, _)| self.limits.get(*id))
                    .map(|notice| microprotocol::limits::LimitSummary::from(&notice.limit));
                entry
            })
            .collect()
    }

    /// the wire's entries for a microspace's inactive agents (120156),
    /// newest first: one `active` lists, or a session here runs, is left
    /// out; the state is `unknown`, the status `off_status`'s, given its
    /// waiting mail, as the apps' tree has it (`infos_at`)
    fn inactive_entries(
        &self,
        location: &str,
        dir: &std::path::Path,
        active: &[Active],
    ) -> Vec<AgentEntry> {
        agents::inactive_in(&conversations::directory(dir))
            .iter()
            .filter(|agent| !active.iter().any(|holder| holder.stamp == agent.stamp))
            .filter(|agent| self.session_on(location, &agent.stamp).is_none())
            .map(|agent| {
                let mail = self.mail.waiting_for("", location, Some(&agent.stamp));
                let mut entry = self.entry_of(location, dir, agent);
                entry.status = Some(self.off_status(location, &agent.stamp, false, mail));
                entry
            })
            .collect()
    }

    /// an agent's wire entry as its store has it, active or not: the state
    /// `unknown`, no status and no limit, which only a running one has
    fn entry_of(&self, location: &str, dir: &std::path::Path, agent: &Active) -> AgentEntry {
        let code = self.code_of(location);
        let provider = match (&agent.provider, &agent.model) {
            (Some(provider), Some(model)) => format!("{provider}/{model}"),
            (Some(provider), None) => provider.clone(),
            _ => String::new(),
        };
        let convos = conversations::directory(dir);
        let starter = agent.starter.as_deref().map_or_else(String::new, |raw| {
            agents::starter_address(raw, |other| {
                self.convos_of_code(other)
                    .or_else(|| (other == code).then(|| convos.clone()))
            })
        });
        AgentEntry {
            name: agent.name.clone().unwrap_or_else(|| agent.short.clone()),
            address: format!("{code}/{}", agent.short),
            starter,
            role: agent.role.clone().unwrap_or_default(),
            provider,
            // the pin, on purpose: the summary carries the resolved one
            tier: agent.tier.clone(),
            state: AgentState::Unknown,
            status: None,
            started: agent.started.clone(),
            file: agent.file.clone(),
            limit: None,
            // stopped after its turn, or to be (`hub::stopping`)
            stop: self.stop_at(location, &agent.stamp).cloned(),
        }
    }

    /// after an agent's output: its starter, role and file are read once
    /// its conversation is known (an editor open on the file is then
    /// announced to it), and a start is up once it is; a read at its start
    /// (`announce_started`, `learn_resumed`) stands, with any `meta-changed`
    /// told over it since, and leaves that output's other steps to it (113131)
    pub(super) fn agent_output(&mut self, session: &str) {
        let Some(stamp) = self.stamp_of(session) else {
            return;
        };
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let known = live
            .agent_fields
            .as_ref()
            .is_some_and(|(have, _)| *have == stamp);
        let first = live.first_output.as_deref() != Some(stamp.as_str());
        // a new agent whose read missed its just-made package: tried again,
        // a few times, once the kept scan lists it (150942)
        let missed = known
            && live.name.is_some()
            && live
                .agent_fields
                .as_ref()
                .is_some_and(|(_, fields)| fields.package.is_none());
        if !known {
            self.learn_fields(session, &stamp);
        } else if missed && self.package_try_due(session) {
            let location = self.sessions[session].location.clone();
            let mut scans = false;
            let listed = match self.locate(&location) {
                Ok((_, dir)) => {
                    let convos = self.convos(&location, &dir);
                    // with no rescanner a missed lookup scans on this thread
                    scans = !conversations::watched(&convos);
                    !conversations::known_where(&convos, |entry| entry.stamp == stamp)
                        .is_empty()
                }
                Err(_) => false,
            };
            if let Some(live) = self.sessions.get_mut(session) {
                live.package_tries.last = Some(Instant::now());
                // a read counts, and so does a miss that scans; a miss on
                // a watched store is a cheap lookup
                if listed || scans {
                    live.package_tries.count += 1;
                }
            }
            if listed {
                self.learn_fields(session, &stamp);
                self.refresh(session);
            }
        }
        if first {
            if let Some(live) = self.sessions.get_mut(session) {
                live.first_output = Some(stamp.clone());
            }
            self.editor_known(session);
            self.audit_announced(session);
            self.ends_known(session, &stamp);
        }
        self.starting_up(session, &stamp);
    }

    /// whether a new agent's package may be read again now: under the cap,
    /// inside the window after its start, and a gap since the last try
    fn package_try_due(&self, session: &str) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|live| live.package_tries.due())
    }

    /// a client's resume of the conversation `id` (a package's id, or an old
    /// agent's name): its own fields, its package among them, read at the
    /// start, for its first summary; its first output's steps still wait for
    /// MICA (113131); an id that names no stamp (an anonymous agent's) is
    /// left for MICA to tell
    pub(super) fn learn_resumed(&mut self, session: &str, id: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let Ok((_, dir)) = self.locate(&live.location) else {
            return;
        };
        let stamp = conversations::stamp_in(&self.convos(&live.location, &dir), id);
        let stamped = microharness_convos::names::stamp_of(std::path::Path::new(&stamp));
        if stamped.as_deref() == Some(stamp.as_str()) {
            self.learn_fields(session, &stamp);
        }
    }

    /// the starter (as `CODE/NAME`) and role of the conversation `stamp` of
    /// an agent session, from its `meta.json`
    pub(super) fn learn_fields(&mut self, session: &str, stamp: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let Ok((_, dir)) = self.locate(&live.location) else {
            return;
        };
        let convos = self.convos(&live.location, &dir);
        let mut fields = agents::fields_in(&convos, stamp);
        fields.starter = fields.starter.map(|raw| {
            agents::starter_address(&raw, |code| {
                self.convos_of_code(code)
                    .or_else(|| (code == self.code_of(&live.location)).then(|| convos.clone()))
            })
        });
        match conversations::placed_of(&convos, stamp) {
            Some(note) => self.placed.insert(session.to_owned(), note),
            None => self.placed.remove(session),
        };
        // named in `[agents] standing`, as `resume_items` finds them
        let standing = agents::standing(&dir)
            .iter()
            .filter_map(|name| agents::by_name(&convos, name))
            .any(|found| found.stamp == stamp);
        let live = self.sessions.get_mut(session).expect("just found");
        live.standing = standing;
        // a `meta-changed` that came before its conversation was known
        // (kept under no stamp) still holds; and `stay_awake`, which only
        // `meta-changed` tells (the meta's reading leaves it out), stays
        // with its conversation
        if let Some((told, earlier)) = &live.agent_fields {
            // (a re-read of the same conversation keeps it too: 150942)
            if told.is_empty() || told == stamp {
                fields.starred = earlier.starred;
            }
            if told.is_empty() || told == stamp {
                fields.stay_awake = earlier.stay_awake;
            }
        }
        live.agent_fields = Some((stamp.to_owned(), fields));
    }

    /// MICA's `meta-changed` (at its start, at a switch, at `/star`,
    /// `/unstar`, `/stay-awake` and `/allow-sleep`): taken into the agent's
    /// summary over what its `meta.json` said, a field it leaves out left as
    /// it was, and never relayed; the changed summary goes out as a
    /// `session-updated`
    pub(super) fn meta_changed(&mut self, session: &str, payload: &Value) {
        let starred = payload.get("starred").and_then(Value::as_bool);
        let stay_awake = payload.get("stay_awake").and_then(Value::as_bool);
        // as any other line first: its conversation's meta is read (so the
        // event lands on the newest read), and a start or resume is
        // recorded and answered
        self.agent_output(session);
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        if starred.is_some() || stay_awake.is_some() {
            // with no conversation known yet, kept under no stamp for its
            // first read
            let (_, fields) = live
                .agent_fields
                .get_or_insert_with(|| (String::new(), SummaryFields::default()));
            if let Some(starred) = starred {
                fields.starred = starred;
            }
            if let Some(stay_awake) = stay_awake {
                fields.stay_awake = stay_awake;
            }
        }
        self.refresh(session);
    }

    /// the start of `session`, if it is one, is up: answered, and recorded
    fn starting_up(&mut self, session: &str, stamp: &str) {
        let Some(pending) = self.starting.remove(session) else {
            return;
        };
        let code = self.code_of(&pending.location);
        let convos = conversations::directory(&pending.dir);
        let address =
            agents::address_in(&convos, &code, stamp).unwrap_or_else(|| format!("{code}/{stamp}"));
        match &pending.caller {
            Caller::Agent(caller) => {
                let request = Request::AgentStarted {
                    req: pending.req.clone(),
                    address,
                    session: session.into(),
                    warning: String::new(),
                };
                self.tell_agent(caller, &request);
            }
            Caller::Queue(client) => self.clients.send(
                *client,
                Outbound::AgentStarted {
                    req: Some(pending.req.clone()).filter(|req| !req.is_empty()),
                    address,
                    session: session.into(),
                },
            ),
        }
        self.audit_started_for(
            Who::new(
                Some(&agents::audit_address_in(&convos, &code, stamp)),
                Some(stamp),
                &pending.dir.display().to_string(),
            ),
            &pending.starter,
            pending.role,
            &pending.model,
            &pending.task,
        );
    }

    /// what a pending start's MICA says on stderr, kept for a refusal
    pub(super) fn starting_stderr(&mut self, session: &str, text: &str) {
        if let Some(pending) = self.starting.get_mut(session) {
            if pending.stderr.len() < DETAIL_CAP * 4 {
                pending.stderr.push_str(text.trim_end());
                pending.stderr.push('\n');
            }
        }
    }

    /// a pending start's MICA exited before it was up
    pub(super) fn starting_failed(&mut self, session: &str, code: Option<i32>) {
        let Some(pending) = self.starting.remove(session) else {
            return;
        };
        let (reason, detail) = refusal_for(
            &pending.stderr,
            code,
            !pending.provider.is_empty(),
            !pending.model.is_empty(),
        );
        self.refuse_to(&pending.caller, &pending.req, reason, detail, Vec::new());
    }

    /// a start still pending when its session is replaced (a restart)
    pub(super) fn starting_moved(&mut self, from: &str, to: &str) {
        if let Some(pending) = self.starting.remove(from) {
            self.starting.insert(to.into(), pending);
        }
    }

    /// a start not yet up whose agent switched to another (`/agent X`): it
    /// is refused, never answered with the other agent
    pub(super) fn starting_switched(&mut self, session: &str) {
        let Some(pending) = self.starting.remove(session) else {
            return;
        };
        let detail = "the new agent switched to another agent before it was up".to_owned();
        self.refuse_to(
            &pending.caller,
            &pending.req,
            StartRefusal::Other,
            detail,
            vec![],
        );
    }

    /// pending starts past their deadline are refused, and their agents
    /// stopped
    pub(super) fn starting_due(&mut self, now: Instant) {
        let late: Vec<SessionId> = self
            .starting
            .iter()
            .filter(|(_, pending)| now >= pending.deadline)
            .map(|(session, _)| session.clone())
            .collect();
        for session in late {
            let Some(pending) = self.starting.remove(&session) else {
                continue;
            };
            let detail = match pending.stderr.trim() {
                "" => "the new agent didn't start in time".to_owned(),
                said => cut(said),
            };
            self.refuse_to(
                &pending.caller,
                &pending.req,
                StartRefusal::Other,
                detail,
                vec![],
            );
            self.end(&session, EndReason::Stopped);
        }
    }

    pub(super) fn starting_deadline(&self) -> Option<Instant> {
        self.starting.values().map(|pending| pending.deadline).min()
    }
}

/// the microspace a session works in: a file's view's is its file's
/// microspace (its session's location is the file's folder)
pub(super) fn microspace_of(live: &super::Session) -> String {
    live.viewing.as_ref().map_or_else(
        || live.location.clone(),
        |viewing| viewing.microspace.clone(),
    )
}

/// the reason a start failed, and its `detail`, from its MICA's stderr and
/// exit code: the reason its exit code names first (78 to 81,
/// `StartRefusal::from_exit_code`, 083017), else from its words:
/// `bad-provider` and `bad-model` when they name the one that was given,
/// `name-taken` when they say the name is, else `other`; MICA's safe-mode
/// hint (from its line starting `to start anyway`) is left out of both,
/// since it names `--model` whatever went wrong (083017)
fn refusal_for(
    stderr: &str,
    code: Option<i32>,
    gave_provider: bool,
    gave_model: bool,
) -> (StartRefusal, String) {
    let said = before_hint(stderr).trim();
    let reason = code
        .and_then(StartRefusal::from_exit_code)
        .unwrap_or_else(|| reason_in(said, gave_provider, gave_model));
    let detail = if said.is_empty() {
        match code {
            Some(code) => format!("MICA exited with code {code} and no message"),
            None => "MICA exited with no message".to_owned(),
        }
    } else {
        cut(said)
    };
    (reason, detail)
}

/// the reason MICA's words give, for an exit code that names none (a MICA
/// from before 083017, or a failure that isn't a refusal)
fn reason_in(said: &str, gave_provider: bool, gave_model: bool) -> StartRefusal {
    let lower = said.to_lowercase();
    let says = |word: &str| lower.contains(word);
    let provider = gave_provider && says("provider");
    let model = gave_model && says("model");
    if says("name") && (says("taken") || says("already") || says("exists")) {
        StartRefusal::NameTaken
    } else if provider && (!model || says("unknown provider") || says("no such provider")) {
        StartRefusal::BadProvider
    } else if model {
        StartRefusal::BadModel
    } else {
        StartRefusal::Other
    }
}

/// the start of the line MICA's config refusals end with, which tells how to
/// start in safe mode (`--provider-url URL --model MODEL`)
const SAFE_MODE_HINT: &str = "to start anyway";

/// MICA's words before its safe-mode hint, or all of them when it gave none
fn before_hint(stderr: &str) -> &str {
    stderr
        .match_indices(SAFE_MODE_HINT)
        .map(|(at, _)| at)
        .find(|&at| at == 0 || stderr[..at].ends_with('\n'))
        .map_or(stderr, |at| &stderr[..at])
}

/// the end of some of an agent's words (its last lines say why it failed),
/// within `DETAIL_CAP` characters
fn cut(text: &str) -> String {
    let count = text.chars().count();
    if count <= DETAIL_CAP {
        return text.to_owned();
    }
    let tail: String = text.chars().skip(count - DETAIL_CAP).collect();
    format!("...{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_the_agent_names_is_a_bad_provider() {
        let (reason, detail) = refusal_for("unknown provider \"nope\"\n", Some(2), true, true);
        assert_eq!(reason, StartRefusal::BadProvider);
        assert_eq!(detail, "unknown provider \"nope\"");
    }

    #[test]
    fn a_model_the_agent_names_is_a_bad_model() {
        let (reason, _) = refusal_for("no model 'x' for provider 'y'", Some(2), true, true);
        assert_eq!(reason, StartRefusal::BadModel);
        let (reason, _) = refusal_for("unknown model 'x'", Some(2), false, true);
        assert_eq!(reason, StartRefusal::BadModel);
    }

    #[test]
    fn words_about_what_was_not_given_are_other() {
        let (reason, _) = refusal_for("the provider is down", Some(1), false, false);
        assert_eq!(reason, StartRefusal::Other);
    }

    #[test]
    fn a_name_the_agent_says_is_taken_is_name_taken() {
        let (reason, _) = refusal_for("the name 'x' is already taken", Some(2), false, false);
        assert_eq!(reason, StartRefusal::NameTaken);
    }

    /// s58's stderr (083017): a script defined at two levels, then MICA's
    /// safe-mode hint, whose `--model MODEL` once made it a bad model
    const S58: &str = "error: script get-latest is defined at the user level \
        (/u/safe-scripts/get-latest.md) and the microspace level \
        (/m/safe-scripts/get-latest.md); rename or remove all but one\n\n\
        to start anyway, with the broken parts left out, and have MICA help fix them: \
        microscope --safe-mode (add --provider-url URL --model MODEL for an \
        OpenAI-compatible endpoint when no provider works)\n";

    #[test]
    fn the_safe_mode_hint_names_no_reason() {
        let (reason, detail) = refusal_for(S58, Some(1), true, true);
        assert_eq!(reason, StartRefusal::Other);
        assert!(detail.starts_with("error: script get-latest is defined"), "{detail}");
        assert!(detail.ends_with("rename or remove all but one"), "{detail}");
        assert!(!detail.contains("--safe-mode"), "{detail}");
    }

    #[test]
    fn a_bad_model_before_the_hint_is_still_a_bad_model() {
        let said = "error: unknown model 'x'\n\nto start anyway, ... --model MODEL ...)";
        let (reason, detail) = refusal_for(said, Some(1), false, true);
        assert_eq!(reason, StartRefusal::BadModel);
        assert_eq!(detail, "error: unknown model 'x'");
    }

    #[test]
    fn silence_says_the_exit_code() {
        let (reason, detail) = refusal_for("", Some(3), true, true);
        assert_eq!(reason, StartRefusal::Other);
        assert!(detail.contains("code 3"), "{detail}");
    }

    #[test]
    fn a_start_that_exits_78_is_bad_config() {
        let (reason, detail) = refusal_for(S58, Some(78), true, true);
        assert_eq!(reason, StartRefusal::BadConfig);
        assert!(detail.ends_with("rename or remove all but one"), "{detail}");
        assert!(!detail.contains("--safe-mode"), "{detail}");
    }

    #[test]
    fn the_exit_code_wins_over_the_words() {
        let (reason, _) = refusal_for("the provider is down", Some(80), true, false);
        assert_eq!(reason, StartRefusal::BadModel);
        let (reason, _) = refusal_for("unknown model 'x'", Some(79), true, true);
        assert_eq!(reason, StartRefusal::BadProvider);
        let (reason, _) = refusal_for("", Some(81), false, false);
        assert_eq!(reason, StartRefusal::NameTaken);
    }

    #[test]
    fn an_old_exit_code_falls_back_to_the_words() {
        let (reason, _) = refusal_for("unknown model 'x'", Some(1), false, true);
        assert_eq!(reason, StartRefusal::BadModel);
        let (reason, _) = refusal_for("unknown model 'x'", None, false, true);
        assert_eq!(reason, StartRefusal::BadModel);
    }

    #[test]
    fn long_words_keep_their_end() {
        let said = format!("{}the reason", "x".repeat(2 * DETAIL_CAP));
        let kept = cut(&said);
        assert!(kept.starts_with("..."));
        assert!(kept.ends_with("the reason"));
        assert_eq!(kept.chars().count(), DETAIL_CAP + 3);
    }
}
