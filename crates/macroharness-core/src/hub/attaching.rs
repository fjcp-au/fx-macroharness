//! `attach-agent` and `detach-agent` (item maha-6; the design is
//! the suite's design `2026-12-02-one-kind-of-agent-design.md`, the wire
//! fx-microprotocol's `docs/agent-packages.md`):
//!
//! - **Attach:** the agent's package is renamed `<file>.agent` beside the
//!   file, with its `about`, `file_id`, `file_hash` and `kind` the file's
//!   (`files::attach_agent`); a file it had is left with none
//! - **Detach:** the package is renamed to the first free `untitled` name in
//!   its folder, and those keys cleared (`files::detach_agent`)
//! - **The answer** is `agent-attached` or `agent-detached`, with the
//!   package's path now, then the refreshed `conversations`
//! - **An idle agent** the harness runs is stopped, renamed and resumed
//!   with its package's folder as its cwd (`Move::Attach`); one at work or
//!   on an approval is refused `agent-busy`
//! - **A refusal changes nothing,** and is checked before anything stops
//! - **Only packages:** an agent of the old store is `not-found` (its
//!   `relink` stays)

use std::path::{Path, PathBuf};

use microprotocol::file_session::About;
use microprotocol::packages::AttachReason;
use microprotocol_util::workdir;

use super::moving::Move;
use super::{Handled, Hub};
use macroharness_spaces::{conversations, files};
use macroharness_wire::kind::ClientId;
use macroharness_wire::walked;
use macroharness_wire::wire::{AgentAttached, Outbound};

/// an attach or a detach: who asked, and what for
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Attach {
    client: ClientId,
    req: Option<String>,
    location: String,
    dir: PathBuf,
    stamp: String,
    /// the file to attach the agent to (from the root `dir`); none to detach
    path: Option<String>,
    /// the file the agent had, whose sessions are left with no agent
    had: Option<String>,
}

impl Hub {
    /// `attach-agent`: the agent `agent` (a stamp) of `location` becomes the
    /// agent of the file `path`
    pub(super) fn attach_agent(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        agent: &str,
        path: &str,
    ) -> Handled {
        let refuse = |reason: AttachReason, message: String| {
            Outbound::attach_refused(req.clone(), reason, message, None)
        };
        let (location, dir, stamp, had) = self.attach_target(&req, location, agent)?;
        let outside = |what: String| {
            refuse(
                AttachReason::OutsideMicrospace,
                format!("{path} is outside the microspace{what}"),
            )
        };
        let path = workdir::normalise(path).ok_or_else(|| outside(String::new()))?;
        let target = dir.join(&path);
        // a link is never followed: one on the way, or at the end, is outside
        match walked::kind(&target) {
            Ok(walked::Kind::Link) => return Err(outside(": it is a link".into())),
            Err(err) => {
                if let Some(link) = walked::link_refused(&err) {
                    return Err(outside(format!(
                        ": {} is a link (to {})",
                        link.path.display(),
                        link.target.display()
                    )));
                }
            }
            Ok(_) => {}
        }
        if path == workdir::ROOT || !walked::is_file(&target) {
            return Err(refuse(AttachReason::NotAFile, format!("{path} is not a file")));
        }
        if let Some(why) = files::file_agent_refused(&dir, &target) {
            return Err(refuse(AttachReason::OutsideMicrospace, why));
        }
        let job = Attach {
            client,
            req: req.clone(),
            location,
            dir,
            stamp,
            path: Some(path.clone()),
            had,
        };
        // the same file again changes nothing
        if job.had.as_deref() == Some(path.as_str()) {
            let convos = self.convos(&job.location, &job.dir);
            let package = package_in(&convos, &job.stamp).map(|package| relative(&job.dir, &package));
            self.attach_answer(&job, package.unwrap_or_default());
            return Ok(());
        }
        let convos = self.convos(&job.location, &job.dir);
        if let Some(other) = files::file_agent_of(&convos, &job.dir, &path, &job.stamp) {
            return Err(Outbound::attach_refused(
                req,
                AttachReason::FileHasAgent,
                format!("{path} already has an agent ({other})"),
                Some(other),
            ));
        }
        self.attach_or_wait(job)
    }

    /// `detach-agent`: the file agent `agent` (a stamp) of `location`
    /// becomes a folder agent
    pub(super) fn detach_agent(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        agent: &str,
    ) -> Handled {
        let (location, dir, stamp, had) = self.attach_target(&req, location, agent)?;
        if had.is_none() {
            return Err(Outbound::attach_refused(
                req,
                AttachReason::NotAttached,
                format!("{stamp} has no file"),
                None,
            ));
        }
        self.attach_or_wait(Attach {
            client,
            req,
            location,
            dir,
            stamp,
            path: None,
            had,
        })
    }

    /// the microspace (its location and root), the stamp and the file now
    /// (none for a folder agent) of the agent a request names; `not-found`
    /// for no such agent, or one of the old store
    fn attach_target(
        &self,
        req: &Option<String>,
        location: &str,
        agent: &str,
    ) -> Result<(String, PathBuf, String, Option<String>), Outbound> {
        let not_found = |message: String| {
            Outbound::attach_refused(req.clone(), AttachReason::NotFound, message, None)
        };
        let (location, dir) = self.locate(location).map_err(not_found)?;
        let convos = self.convos(&location, &dir);
        let stamp = conversations::stamp(agent).to_owned();
        let id = files::named(&convos, &stamp)
            .ok_or_else(|| not_found(format!("no agent {agent} in {location}")))?;
        if package_in(&convos, &stamp).is_none() {
            return Err(not_found(format!(
                "{agent} is in the old store, not a package: relink it instead"
            )));
        }
        let had = match files::about(&convos, &id) {
            About::File { path, .. } => Some(path),
            About::Folder => None,
        };
        Ok((location, dir, stamp, had))
    }

    /// the rename now, when nothing runs the agent; when the harness runs it
    /// idle, once it is down (`Move::Attach`); refused while it works, waits
    /// on an approval, or another harness holds it
    fn attach_or_wait(&mut self, job: Attach) -> Handled {
        let refuse = |reason: AttachReason, message: String| {
            Outbound::attach_refused(job.req.clone(), reason, message, None)
        };
        let Some(session) = self.session_on(&job.location, &job.stamp) else {
            let convos = self.convos(&job.location, &job.dir);
            let held = files::named(&convos, &job.stamp)
                .is_some_and(|id| conversations::held_in(&convos, &id));
            if held {
                return Err(refuse(
                    AttachReason::HeldElsewhere,
                    format!("{} is held by a session this harness does not run", job.stamp),
                ));
            }
            self.attach_now(&job);
            return Ok(());
        };
        let live = &self.sessions[&session];
        if live.down.is_some() || !self.stop_idle(&session) {
            return Err(refuse(
                AttachReason::AgentBusy,
                format!("{} is at work: try again when it is idle", job.stamp),
            ));
        }
        self.move_waits(&session, Move::Attach(job));
        Ok(())
    }

    /// the rename and the answer; the package's folder from the root when it was renamed, none when
    /// it was refused (the refusal sent)
    pub(super) fn attach_now(&mut self, job: &Attach) -> Option<String> {
        let convos = self.convos(&job.location, &job.dir);
        let renamed = match package_in(&convos, &job.stamp) {
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no agent {} in {}", job.stamp, job.location),
            )),
            Some(package) => match &job.path {
                Some(path) => files::attach_agent(&convos, &job.dir, &package, path),
                None => files::detach_agent(&convos, &job.dir, &package),
            },
        };
        let package = match renamed {
            Ok(package) => relative(&job.dir, &package),
            Err(err) => {
                let out = self.attach_failed(job, &convos, &err);
                self.clients.send(job.client, out);
                return None;
            }
        };
        self.attach_answer(job, package.clone());
        Some(package)
    }

    /// the asker told it is done, with the listing scanned again
    fn attach_answer(&mut self, job: &Attach, package: String) {
        let out = match &job.path {
            Some(path) => Outbound::AgentAttached(Box::new(AgentAttached {
                location: job.location.clone(),
                req: job.req.clone(),
                agent: job.stamp.clone(),
                path: path.clone(),
                package,
            })),
            None => Outbound::AgentDetached {
                location: job.location.clone(),
                req: job.req.clone(),
                agent: job.stamp.clone(),
                package,
            },
        };
        self.clients.send(job.client, out);
        let convos = self.convos(&job.location, &job.dir);
        let items = self.infos_at(&job.location, conversations::rescan_in(&convos));
        self.clients
            .send(job.client, Outbound::Conversations { req: None, items });
    }

    /// the refusal for a rename that failed
    fn attach_failed(&self, job: &Attach, convos: &Path, err: &std::io::Error) -> Outbound {
        let refuse = |reason: AttachReason, file_agent: Option<String>| {
            Outbound::attach_refused(job.req.clone(), reason, err.to_string(), file_agent)
        };
        match err.kind() {
            std::io::ErrorKind::NotFound => refuse(AttachReason::NotFound, None),
            std::io::ErrorKind::ResourceBusy => refuse(AttachReason::HeldElsewhere, None),
            std::io::ErrorKind::InvalidInput => refuse(AttachReason::OutsideMicrospace, None),
            std::io::ErrorKind::AlreadyExists => {
                let other = job.path.as_deref().and_then(|path| {
                    files::file_agent_of(convos, &job.dir, path, &job.stamp)
                });
                refuse(AttachReason::FileHasAgent, other)
            }
            _ => Outbound::error(
                job.req.clone(),
                None,
                format!("can't move {}'s package: {err}", job.stamp),
            ),
        }
    }

    /// a folder agent brought down for an attach or a detach has exited:
    /// renamed, it resumes with its package's folder as its cwd; refused, it
    /// resumes where it was
    pub(super) fn attach_exit(&mut self, session: &str, code: Option<i32>, job: Attach) {
        let place = self.attach_now(&job).map(|package| {
            let cwd = Path::new(&package)
                .parent()
                .and_then(Path::to_str)
                .filter(|parent| !parent.is_empty());
            (job.location.clone(), workdir::or_root(cwd))
        });
        self.restart_to(session, Some(code), false, place);
    }

    /// an attach or a detach that waited, dropped (a stop, or the session
    /// gone first): nothing changed, and the asker is told
    pub(super) fn attach_dropped(&mut self, job: Attach) {
        let out = Outbound::attach_refused(
            job.req,
            AttachReason::AgentBusy,
            format!("{} stopped before it moved: nothing changed", job.stamp),
            None,
        );
        self.clients.send(job.client, out);
    }
}

/// the agent `stamp`'s package folder, when it is a package (not the old
/// store's)
fn package_in(convos: &Path, stamp: &str) -> Option<PathBuf> {
    let id = files::named(convos, stamp)?;
    let conversation = conversations::path_in(convos, &id);
    if conversation.starts_with(convos) {
        return None;
    }
    conversation.parent().map(Path::to_path_buf)
}

/// `path` from the root `dir`, as the wire gives a package
fn relative(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}
