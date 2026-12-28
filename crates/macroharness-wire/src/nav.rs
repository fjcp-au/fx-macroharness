//! The navigation tree (docs/protocol.md, "Navigation tree"): the sidebar's
//! rows as maha builds them, sent as `nav-root` and `nav-microspace`, and
//! each open row's children as `nav-level` ([`crate::wire::Outbound`]). Only maha sends them and only fx-scopekit
//! reads them, so they live here, not in fx-microprotocol (the suite's design repo's
//! `docs/2026-12-03-maha-builds-the-tree-design.md`).

use serde::{Deserialize, Serialize};

use crate::wire::SessionId;

/// the `hello` feature that says this harness sends the tree
pub const FEATURE: &str = "nav-tree";

/// the `hello` feature that says this harness answers `nav-open`,
/// `nav-close` and `nav-hidden` with `nav-level`s (133156)
pub const FEATURE_LEVELS: &str = "nav-levels";

/// at most this many rows in one level; the rest are counted in `more`
pub const LEVEL_CAP: usize = 100;

/// the key of a macrospace root's own microspace row (133156): `.` is the
/// root's level, so the row that holds the root's agents has a key of its own
pub const ROOT_MICROSPACE_KEY: &str = "microspace:.";

/// a value a node keeps for maha's own use: never sent, and no part of a
/// node's equality, so rows that send the same line are the same rows and
/// the hub's "changed?" checks push nothing for it
#[derive(Debug, Clone, Copy, Default)]
pub struct Unsent<T>(pub T);

impl<T> PartialEq for Unsent<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<T> Eq for Unsent<T> {}

/// what a node is
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NavKind {
    /// a folder on the way to a microspace (`nav-root` only)
    Folder,
    /// a microspace (`nav-root` only), a leaf naming its `location`
    Microspace,
    /// a folder inside a microspace, on the way to an agent
    Directory,
    Agent,
    /// a file an agent or a viewer is on
    File,
    /// one of an agent's shells
    Shell,
    /// one of an agent's scheduled prompts
    Reminder,
    /// a terminal session, at its working directory
    Terminal,
    /// a kind this reader doesn't know, from a newer harness: read, never
    /// sent; a client skips the row and its children
    #[serde(other)]
    Unknown,
}

/// one row of the tree. Every node has `key`, `kind`, `label` and
/// `children`; the rest is what its kind needs, absent otherwise
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavNode {
    /// stable across sends, so an app keeps its expansion and selection: a
    /// folder's, microspace's or directory's path from the macrospace root
    /// (`.` the root), `agent:<ms>|<id>`, `file:<path from the macrospace
    /// root>`, `shell:<ms>|<agent id>/<name>`, `reminder:<ms>|<prompt id>`,
    /// `<ms>` its microspace's own key, so a key is unique across the
    /// macrospace (133156)
    pub key: String,
    pub kind: NavKind,
    /// the row's text; an agent's is its listing's `short` (its name, else
    /// a file agent's file, ...), never chosen by its place in the tree
    pub label: String,
    /// its rows, in order
    #[serde(default)]
    pub children: Vec<NavNode>,
    /// a microspace's location, as `microspaces` lists it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// an agent's id (its `conversations` item's `id`), or a reminder's
    /// scheduled prompt's id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// the session running the agent (absent when none does), or the
    /// session owning the shell
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// a file's path from its microspace's root
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// a file that is a symbolic link or a Finder alias: where it leads
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<NavLink>,
    /// the file is no longer there: sent only when true
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// a shell's name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// a dot file, a git-ignored path, or anything under an ignored folder:
    /// sent only when true, and only to a client that shows hidden files
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// a starred agent: it sorts first in its list (230656); never sent,
    /// the order of the rows says it
    #[serde(skip)]
    pub starred: Unsent<bool>,
}

impl NavNode {
    fn bare(kind: NavKind, key: String, label: impl Into<String>) -> Self {
        Self {
            key,
            kind,
            label: label.into(),
            children: Vec::new(),
            location: None,
            id: None,
            session: None,
            path: None,
            link: None,
            gone: false,
            shell: None,
            hidden: false,
            starred: Unsent(false),
        }
    }

    /// a folder, by its path from the macrospace root (`.` the root)
    pub fn folder(path: &str, label: impl Into<String>) -> Self {
        Self::bare(NavKind::Folder, path.to_owned(), label)
    }

    /// a microspace, by its location; the macrospace root's own (`.`) is
    /// keyed [`ROOT_MICROSPACE_KEY`]
    pub fn microspace(location: &str, label: impl Into<String>) -> Self {
        let key = match location {
            "" | "." => ROOT_MICROSPACE_KEY.to_owned(),
            location => location.to_owned(),
        };
        Self {
            location: Some(location.to_owned()),
            ..Self::bare(NavKind::Microspace, key, label)
        }
    }

    /// a directory inside a microspace, by its path from the macrospace root
    pub fn directory(path: &str, label: impl Into<String>) -> Self {
        Self::bare(NavKind::Directory, path.to_owned(), label)
    }

    /// an agent, by its microspace's location and its id, and the session
    /// running it if any; `label` its package's folder name (153920)
    pub fn agent(
        location: &str,
        id: &str,
        label: impl Into<String>,
        session: Option<SessionId>,
    ) -> Self {
        let key = format!("agent:{}|{id}", microspace_key(location));
        Self {
            id: Some(id.to_owned()),
            session,
            ..Self::bare(NavKind::Agent, key, label)
        }
    }

    /// a file, by its microspace's location and its path from that
    /// microspace's root
    pub fn file(location: &str, path: &str, label: impl Into<String>, gone: bool) -> Self {
        let key = match location {
            "" | "." => format!("file:{path}"),
            _ => format!("file:{location}/{path}"),
        };
        Self {
            path: Some(path.to_owned()),
            gone,
            ..Self::bare(NavKind::File, key, label)
        }
    }

    /// one of an agent's shells: its microspace's location, the agent's id,
    /// its session, the shell's name
    pub fn shell(
        location: &str,
        agent: &str,
        session: SessionId,
        name: &str,
        label: impl Into<String>,
    ) -> Self {
        let key = format!("shell:{}|{agent}/{name}", microspace_key(location));
        Self {
            session: Some(session),
            shell: Some(name.to_owned()),
            ..Self::bare(NavKind::Shell, key, label)
        }
    }

    /// one of an agent's scheduled prompts, by its microspace's location and
    /// its id
    pub fn reminder(location: &str, id: &str, label: impl Into<String>) -> Self {
        let key = format!("reminder:{}|{id}", microspace_key(location));
        Self {
            id: Some(id.to_owned()),
            ..Self::bare(NavKind::Reminder, key, label)
        }
    }

    /// a terminal session, by its id
    pub fn terminal(session: SessionId, label: impl Into<String>) -> Self {
        let key = format!("terminal:{session}");
        Self {
            session: Some(session),
            ..Self::bare(NavKind::Terminal, key, label)
        }
    }

    /// this node, with these rows under it
    pub fn with(mut self, children: Vec<NavNode>) -> Self {
        self.children = children;
        self
    }

    /// this node, leading where `link` says (a file that is a link or an
    /// alias), or nowhere
    pub fn linked(mut self, link: Option<NavLink>) -> Self {
        self.link = link;
        self
    }

    /// this node, marked hidden (a dot file or a git-ignored path)
    pub fn hide(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// this node, starred or not (an agent, as its `meta.json` says)
    pub fn star(mut self, starred: bool) -> Self {
        self.starred = Unsent(starred);
        self
    }
}

/// where a file row that is a symbolic link or a Finder alias leads
/// (the suite's design `2026-12-05-link-arrow-design.md`): followed only
/// inside the macrospace; an original outside it is named, never looked at
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavLink {
    /// the original's absolute path, as far as maha could tell; absent when
    /// an alias holds no path
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// the key of the original's own row, when it is inside the macrospace
    /// and on disk
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// the original is a folder inside the macrospace: sent only when true
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
    /// the original should be inside the macrospace but isn't there: sent
    /// only when true
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// for `nav-level`'s `more`: absent when nothing was left out
pub(crate) fn is_zero(more: &u32) -> bool {
    *more == 0
}

/// a microspace's own node key, from its location: as [`NavNode::microspace`]
/// keys it, `.` the root
fn microspace_key(location: &str) -> &str {
    match location {
        "" => ".",
        location => location,
    }
}

#[cfg(test)]
mod tests;
