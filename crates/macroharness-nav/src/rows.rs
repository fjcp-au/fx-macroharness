//! `nav-microspace`'s rows: one microspace's agents, placed once per build
//! (macs's `WorkdirTree.place`, `rowPlace` and `sidebarPlace`), with the
//! directories and files that hold them.
//!
//! - **An agent with a file** is the child of its file's node, wherever it
//!   is
//! - **Any other agent** sits at its package's owner (its folder, or the
//!   folder above an `agents/` folder, 105022), else (no package: the
//!   old store) at the root; its home and working directory place nothing
//!   (153920)
//! - **An agent's label** is its package's folder name, less `.agent`; one
//!   with no package keeps its listed name
//! - **A terminal** sits at its folder ([`crate::split`]), or the folder
//!   above the package it is in
//! - **A file open inside a package** has no row (023238): the agent's own
//!   row is its one place
//! - **A level's rows:** its agents, terminals, directories and files, one list in
//!   Finder's order by label, every kind together (131403, `order::sort`),
//!   its starred agents first (230656)
//! - **An agent's rows:** its session's shells and its scheduled prompts,
//!   one list in the same order

use std::collections::{BTreeMap, HashMap};

use macroharness_wire::nav::NavNode;
use macroharness_wire::wire::{ConversationAbout, ConversationInfo, SessionId};
use microprotocol::file_session::About;
use microprotocol::scheduled_prompt::ScheduledPrompt;
use microprotocol::shell::ShellInfo;
use microprotocol_util::locations;
use microprotocol_util::workdir::{self, ROOT};

use crate::level::{above_package, inside_package};
use crate::order::sort;
use crate::terminals::{terminal_node, Terminal};

/// a session of this harness running an agent, as its summary has it
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Live {
    pub session: SessionId,
    /// its shells, in the summary's order
    pub shells: Vec<ShellInfo>,
}

/// a file a viewer or an editor is on
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenFile {
    /// its path from the microspace root
    pub path: String,
    /// it is no longer there
    pub gone: bool,
}

/// what the hub holds for one microspace
#[derive(Debug, Clone, Copy)]
pub struct Microspace<'a> {
    /// its location, as `microspaces` lists it: its node's key
    pub location: &'a str,
    /// its `conversations` listing (an item of another location is left out)
    pub conversations: &'a [ConversationInfo],
    /// this harness's sessions running its agents
    pub live: &'a [Live],
    /// its scheduled prompts, in the order held
    pub prompts: &'a [ScheduledPrompt],
    /// the files its viewers and editors are on
    pub open: &'a [OpenFile],
    /// the terminals in it, each `at` a path from its root ([`crate::split`])
    pub terminals: &'a [Terminal],
}

/// the rows of `nav-microspace` for one microspace
pub fn microspace(input: &Microspace<'_>) -> Vec<NavNode> {
    let live: HashMap<&str, &Live> = input.live.iter().map(|live| (live.session.as_str(), live)).collect();
    let mut top = Level::default();
    for open in input.open {
        if let Some(path) = in_form(&open.path).filter(|path| !inside_package(path)) {
            top.file(&path).gone |= open.gone;
        }
    }
    for convo in input.conversations.iter().filter(|convo| convo.location == input.location) {
        if let Some((path, gone)) = file_of(convo) {
            let held = top.file(&path);
            held.gone |= gone;
            held.agents.push(convo);
        } else {
            top.level(place(convo.package.as_deref()).as_deref()).agents.push(convo);
        }
    }
    for terminal in input.terminals {
        let at = in_form(&terminal.at);
        top.level(at.as_deref().and_then(above_package)).terminals.push(terminal);
    }
    Rows { input, live }.level(&top, None)
}

/// the agents, terminals, directories and files at one level of the
/// microspace
#[derive(Default)]
struct Level<'a> {
    agents: Vec<&'a ConversationInfo>,
    terminals: Vec<&'a Terminal>,
    /// by name
    dirs: BTreeMap<String, Level<'a>>,
    /// by name
    files: BTreeMap<String, Held<'a>>,
}

/// a file's node: whether it is gone, and the agents on it
#[derive(Default)]
struct Held<'a> {
    gone: bool,
    agents: Vec<&'a ConversationInfo>,
}

impl<'a> Level<'a> {
    /// the level at `dir` (a path from the microspace root; `None` this
    /// one), made with the levels on the way
    fn level(&mut self, dir: Option<&str>) -> &mut Level<'a> {
        let Some(dir) = dir else { return self };
        dir.split('/').fold(self, |level, name| level.dirs.entry(name.to_owned()).or_default())
    }

    /// the node of the file at `path`, made with its folder's levels
    fn file(&mut self, path: &str) -> &mut Held<'a> {
        let (dir, name) = match path.rsplit_once('/') {
            Some((dir, name)) => (Some(dir), name),
            None => (None, path),
        };
        self.level(dir).files.entry(name.to_owned()).or_default()
    }
}

/// the rows' maker: the input, and its live sessions by id
struct Rows<'a, 'b> {
    input: &'b Microspace<'a>,
    live: HashMap<&'a str, &'a Live>,
}

impl Rows<'_, '_> {
    /// the rows of `level`, at `at` (a path from the microspace root;
    /// `None` the root)
    fn level(&self, level: &Level<'_>, at: Option<&str>) -> Vec<NavNode> {
        let mut nodes = self.agents(&level.agents);
        nodes.extend(level.terminals.iter().map(|terminal| terminal_node(&terminal.session)));
        for (name, inner) in &level.dirs {
            let path = joined(at, name);
            let node = NavNode::directory(&self.key(&path), name.as_str());
            nodes.push(node.with(self.level(inner, Some(path.as_str()))));
        }
        for (name, held) in &level.files {
            let node = NavNode::file(self.input.location, &joined(at, name), name.as_str(), held.gone);
            nodes.push(node.with(self.agents(&held.agents)));
        }
        sort(&mut nodes);
        nodes
    }

    /// the agents' nodes, in the tree's order
    fn agents(&self, agents: &[&ConversationInfo]) -> Vec<NavNode> {
        let mut nodes: Vec<NavNode> = agents.iter().map(|convo| self.agent(convo)).collect();
        sort(&mut nodes);
        nodes
    }

    /// an agent's node: its shells and its scheduled prompts, in the tree's
    /// order (a copy has no prompts: they are its original's, by the stamp
    /// they share)
    fn agent(&self, convo: &ConversationInfo) -> NavNode {
        let location = self.input.location;
        let mut rows = Vec::new();
        if let Some(live) = convo.session.as_deref().and_then(|id| self.live.get(id)) {
            rows.extend(live.shells.iter().map(|shell| {
                let label = shell.label.as_deref().unwrap_or(&shell.name);
                NavNode::shell(location, &convo.id, live.session.clone(), &shell.name, label)
            }));
        }
        if !convo.copy {
            rows.extend(
                self.input.prompts.iter().filter(|prompt| prompt.stamp == convo.stamp).map(|prompt| {
                    let label = match prompt.label.as_str() {
                        "" => prompt.prompt.lines().next().unwrap_or_default(),
                        label => label,
                    };
                    NavNode::reminder(location, &prompt.id, label)
                }),
            );
        }
        sort(&mut rows);
        NavNode::agent(location, &convo.id, label(convo), convo.session.clone())
            .star(convo.starred)
            .with(rows)
    }

    /// a directory's key: its path from the macrospace root (the
    /// microspace's location, then its path in the microspace)
    fn key(&self, path: &str) -> String {
        match self.input.location {
            "" | ROOT => path.to_owned(),
            location => format!("{location}/{path}"),
        }
    }
}

/// where an agent with no file sits: its package's owner (the folder above
/// it, or above that when it sits in an `agents/` folder, 105022); `None`
/// the microspace root (also for an agent with no package)
fn place(package: Option<&str>) -> Option<String> {
    package
        .and_then(in_form)
        .and_then(|package| in_form(locations::package_owner(std::path::Path::new(&package)).to_str()?))
}

/// an agent's label: its package's folder name, less `.agent`, else its
/// listed name
fn label(convo: &ConversationInfo) -> String {
    let folder = convo.package.as_deref().and_then(|package| package.rsplit('/').find(|part| !part.is_empty()));
    match folder.and_then(locations::package_slug) {
        Some(slug) => slug.to_owned(),
        None => convo.short.clone(),
    }
}

/// an agent's file and whether it is gone: a package's file is beside the
/// package, an old-store conversation's is its `about`'s path
fn file_of(convo: &ConversationInfo) -> Option<(String, bool)> {
    match convo.about.as_ref()? {
        ConversationAbout::Package(name) => {
            let folder = convo.package.as_deref().and_then(in_form);
            let path = match folder.as_deref().map(parent) {
                Some(folder) if !folder.is_empty() => format!("{folder}/{name}"),
                _ => name.clone(),
            };
            in_form(&path).map(|path| (path, convo.lost))
        }
        ConversationAbout::Old(About::File { path, orphaned, .. }) => {
            in_form(path).map(|path| (path, *orphaned || convo.lost))
        }
        ConversationAbout::Old(_) => None,
    }
}

/// a path from the microspace root in the working directory's form; `None`
/// for the root itself and for one not in the form
fn in_form(path: &str) -> Option<String> {
    workdir::normalise(path).filter(|form| form != ROOT)
}

/// the folder holding `path` (`""` the root)
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `name` inside `at` (`None` the root)
fn joined(at: Option<&str>, name: &str) -> String {
    at.map_or_else(|| name.to_owned(), |at| format!("{at}/{name}"))
}

#[cfg(test)]
mod tests;
