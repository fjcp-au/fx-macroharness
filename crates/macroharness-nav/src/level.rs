//! `nav-level`'s rows (protocol.md, "Levels"; the suite's design repo's
//! `docs/2026-12-04-tree-on-expand-design.md`): one open row's children,
//! from the outline's rows at that place and one folder's entries on disk.
//!
//! - **One node per path:** a disk entry the outline also has is the
//!   outline's node, keyed as the outline keys it
//! - **A folder, microspace or directory** comes with no children: its own
//!   level fills it; an agent's and a file's rows stay
//! - **Never listed:** `*.agent` packages, nor a file or terminal inside
//!   one ([`inside_package`], [`above_package`]): the agent's own row is its
//!   one place in the tree
//! - **Hidden:** a dot name, a git-ignored path, or anything under an ignored
//!   folder; a hidden disk row is left out unless the client shows hidden
//!   files; an outline row always goes, marked
//! - **At most [`LEVEL_CAP`] rows:** the outline's rows always go; disk rows
//!   fill up to the cap in the tree's order, the rest counted in `more`

use std::collections::{BTreeSet, HashSet};

use macroharness_wire::nav::{NavKind, NavNode, LEVEL_CAP};
use microprotocol_util::locations;
use microprotocol_util::workdir::ROOT;

use crate::order::sort;

/// one entry of a folder on disk, as one `read_dir` gives it (no link
/// followed)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// a folder (a link to one is not: it is a file row)
    pub dir: bool,
}

impl Entry {
    pub fn dir(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            dir: true,
        }
    }

    pub fn file(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            dir: false,
        }
    }
}

/// the row opened
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At<'a> {
    /// the macrospace root (`.`) or a folder above the microspaces, by its
    /// path from the macrospace root
    Folder(&'a str),
    /// a microspace (`path` `None`), or a directory in it, by its path from
    /// the microspace's root
    Microspace {
        location: &'a str,
        path: Option<&'a str>,
    },
}

/// what one level is built from
#[derive(Debug, Clone, Copy)]
pub struct LevelInput<'a> {
    pub at: At<'a>,
    /// the outline's rows at this place (the open row's children in
    /// `nav-root` or `nav-microspace`), with their children
    pub outline: &'a [NavNode],
    /// the folder's entries on disk
    pub entries: &'a [Entry],
    /// the microspaces' locations, so a folder that is one is a `microspace`
    pub microspaces: &'a HashSet<String>,
    /// the git-ignored paths, keyed as the rows are (a path from the
    /// macrospace root; in an anonymous harness, absolute): each one and
    /// everything under it
    pub ignored: &'a BTreeSet<String>,
    /// the client shows hidden files
    pub show_hidden: bool,
}

/// one level: its rows in the tree's order, and how many were left out
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    pub nodes: Vec<NavNode>,
    pub more: u32,
}

/// a folder name is an agent package's (the suffix in force)
pub(crate) fn is_package(name: &str) -> bool {
    locations::package_slug(name).is_some()
}

/// a path from the microspace root has a package among the parts before
/// its last: the last is a file or folder as it is, so `notes.agent` and
/// `my.agent.md` are files
pub(crate) fn inside_package(path: &str) -> bool {
    path.rsplit_once('/').is_some_and(|(dir, _)| dir.split('/').any(is_package))
}

/// a folder path cut at its first package part: the folder above it, `None`
/// the root; a path with no package part comes back as it is
pub(crate) fn above_package(dir: &str) -> Option<&str> {
    let mut end = 0;
    for part in dir.split('/') {
        if is_package(part) {
            return (end > 0).then(|| &dir[..end - 1]);
        }
        end += part.len() + 1;
    }
    Some(dir)
}

/// the rows of one open row's `nav-level`
pub fn level(input: &LevelInput<'_>) -> Level {
    let from_outline: HashSet<&str> = input.outline.iter().map(|node| node.key.as_str()).collect();
    let mut all: Vec<NavNode> = input
        .outline
        .iter()
        .map(|node| {
            let mut node = shallow(node);
            node.hidden |= node_path(&node).is_some_and(|path| hidden(input, &path));
            node
        })
        .collect();
    for entry in input.entries {
        if entry.dir && is_package(&entry.name) {
            continue;
        }
        let mut node = disk_node(input, entry);
        if from_outline.contains(node.key.as_str()) {
            continue;
        }
        node.hidden = hidden(input, &full_path(input.at, &entry.name));
        if node.hidden && !input.show_hidden {
            continue;
        }
        all.push(node);
    }
    sort(&mut all);
    let room = LEVEL_CAP.saturating_sub(from_outline.len());
    let mut taken = 0;
    let mut more = 0u32;
    all.retain(|node| {
        if from_outline.contains(node.key.as_str()) {
            return true;
        }
        if taken < room {
            taken += 1;
            return true;
        }
        more += 1;
        false
    });
    Level { nodes: all, more }
}

/// an outline row as a level holds it: a folder, microspace or directory
/// with no children (its own level fills it), the rest whole
fn shallow(node: &NavNode) -> NavNode {
    match node.kind {
        NavKind::Folder | NavKind::Microspace | NavKind::Directory => {
            node.clone().with(Vec::new())
        }
        _ => node.clone(),
    }
}

/// the node for a disk entry, keyed as the outline keys it
fn disk_node(input: &LevelInput<'_>, entry: &Entry) -> NavNode {
    let name = entry.name.as_str();
    match input.at {
        At::Folder(folder) => {
            let path = joined(folder, name);
            if !entry.dir {
                NavNode::file(ROOT, &path, name, false)
            } else if input.microspaces.contains(&path) {
                NavNode::microspace(&path, name)
            } else {
                NavNode::folder(&path, name)
            }
        }
        At::Microspace { location, path } => {
            let rel = path.map_or_else(|| name.to_owned(), |path| joined(path, name));
            let full = joined(location, &rel);
            if !entry.dir {
                NavNode::file(location, &rel, name, false)
            } else if input.microspaces.contains(&full) {
                NavNode::microspace(&full, name)
            } else {
                NavNode::directory(&full, name)
            }
        }
    }
}

/// a row's path as the ignored set keys it: a folder's, microspace's or
/// directory's key, a file's key without its `file:`; `None` for the rest
fn node_path(node: &NavNode) -> Option<String> {
    match node.kind {
        NavKind::Folder | NavKind::Microspace | NavKind::Directory => Some(node.key.clone()),
        NavKind::File => node.key.strip_prefix("file:").map(str::to_owned),
        _ => None,
    }
}

/// an entry's path, keyed as the rows are
fn full_path(at: At<'_>, name: &str) -> String {
    match at {
        At::Folder(folder) => joined(folder, name),
        At::Microspace { location, path } => {
            let rel = path.map_or_else(|| name.to_owned(), |path| joined(path, name));
            joined(location, &rel)
        }
    }
}

/// a path is hidden when a part of it is a dot name (in a microspace, a part
/// below its root: a microspace in a dot folder shows its own rows), or it or
/// a folder above it is git-ignored
fn hidden(input: &LevelInput<'_>, path: &str) -> bool {
    let scoped = match input.at {
        At::Microspace { location, .. } if location != ROOT => path
            .strip_prefix(location)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(path),
        At::Microspace { .. } => path,
        At::Folder(_) => path,
    };
    if scoped.split('/').any(|part| part.starts_with('.') && part != ROOT) {
        return true;
    }
    let mut at = path;
    loop {
        if input.ignored.contains(at) {
            return true;
        }
        match at.rsplit_once('/') {
            Some((up, _)) if !up.is_empty() => at = up,
            _ => return false,
        }
    }
}

/// `name` inside `folder` (`.` or `""` the root)
fn joined(folder: &str, name: &str) -> String {
    match folder {
        "" | ROOT => name.to_owned(),
        folder => format!("{folder}/{name}"),
    }
}

#[cfg(test)]
mod tests;
