//! `nav-root`'s rows: the folders on the way to the microspaces, nested as
//! on disk, each microspace a leaf naming its `location` (macs's
//! `MacroSpaceTree`, `AnonymousMacroSpace.nodes`), and the terminals in no
//! microspace, under the folders on the way to them.

use std::collections::HashSet;

use macroharness_wire::nav::{NavKind, NavNode};
use macroharness_wire::wire::MicrospaceInfo;
use microprotocol::scratch::WORD;
use microprotocol_util::workdir::{self, ROOT};

use crate::order::{sort, sort_tree};
use crate::terminals::{terminal_node, Terminal};

/// the kind of harness the tree is for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    /// a macrospace's: the walk's microspaces
    Macrospace,
    /// the scratch window's, rooted at the scratch macrospace: as a
    /// macrospace's, the shared scratch microspace last
    Scratch,
    /// an anonymous harness's: its listed folders, with no walk
    Anonymous,
}

/// the rows of `nav-root`, from `microspaces` as the hub lists them (the
/// walk's, in its order), the root's children with no node for the root
/// itself. A macrospace's: each microspace under the folders on the way to
/// it, keyed by its path from the macrospace root, each level one list in
/// Finder's order of labels, folders and microspaces together (131403); a row
/// outside the root (a scratch row, its location absolute) is left out, as
/// macs leaves it. A root that is a microspace itself (listed at `.`) is a
/// microspace row like any other, labelled by its listed name, keyed
/// [`ROOT_MICROSPACE_KEY`](macroharness_wire::nav::ROOT_MICROSPACE_KEY) and
/// sorted with the rest (133156); the folders stay where they are, beside
/// it. The scratch window's: the
/// same, labelled by folder name (macs's `MicroSpace.title`), with the
/// shared scratch microspace last. An anonymous harness's: one microspace
/// row per folder, keyed by its path, in Finder's order of names, ties by
/// path. The terminals in no microspace ([`crate::split`]'s first part) sit
/// at their folders, made on the way; an anonymous harness's at the top.
pub fn root(
    harness: Harness,
    microspaces: &[MicrospaceInfo],
    terminals: &[Terminal],
) -> Vec<NavNode> {
    match harness {
        Harness::Anonymous => anonymous(microspaces, terminals),
        Harness::Macrospace => walked(microspaces, terminals),
        Harness::Scratch => {
            let mut nodes = walked(microspaces, terminals);
            if let Some(at) = nodes.iter().position(|node| node.key == WORD) {
                let shared = nodes.remove(at);
                nodes.push(shared);
            }
            nodes
        }
    }
}

/// the walk's microspaces and the terminals under their folders, in the
/// tree's order
fn walked(microspaces: &[MicrospaceInfo], terminals: &[Terminal]) -> Vec<NavNode> {
    let mut nodes = Vec::new();
    let mut seen = HashSet::new();
    for info in microspaces {
        let Some(location) = workdir::normalise(&info.location) else {
            continue;
        };
        if !seen.insert(location.clone()) {
            continue;
        }
        if location == ROOT {
            nodes.push(NavNode::microspace(ROOT, info.name.as_str()));
            continue;
        }
        let parts: Vec<&str> = location.split('/').collect();
        insert(&mut nodes, &location, &parts, 0);
    }
    for terminal in terminals {
        place_terminal(&mut nodes, terminal);
    }
    sort_tree(&mut nodes);
    nodes
}

/// puts a terminal's row in the folder at its `at` (a path from the
/// macrospace root; the root itself, or one not in that form, the top),
/// making the folders on the way that aren't there
fn place_terminal(nodes: &mut Vec<NavNode>, terminal: &Terminal) {
    let mut level = nodes;
    if let Some(at) = workdir::normalise(&terminal.at).filter(|at| at != ROOT) {
        let parts: Vec<&str> = at.split('/').collect();
        for (depth, name) in parts.iter().enumerate() {
            let path = parts[..=depth].join("/");
            let folder = |node: &NavNode| node.kind == NavKind::Folder && node.key == path;
            let at = match level.iter().position(folder) {
                Some(at) => at,
                None => {
                    level.push(NavNode::folder(&path, *name));
                    level.len() - 1
                }
            };
            level = &mut level[at].children;
        }
    }
    level.push(terminal_node(&terminal.session));
}

/// puts the microspace at `location` (split into `parts`) under `nodes`,
/// `depth` parts down, making the folders on the way that aren't there
fn insert(nodes: &mut Vec<NavNode>, location: &str, parts: &[&str], depth: usize) {
    let name = parts[depth];
    if depth + 1 == parts.len() {
        nodes.push(NavNode::microspace(location, name));
        return;
    }
    let path = parts[..=depth].join("/");
    let at = match nodes.iter().position(|node| node.kind == NavKind::Folder && node.key == path) {
        Some(at) => at,
        None => {
            nodes.push(NavNode::folder(&path, name));
            nodes.len() - 1
        }
    };
    insert(&mut nodes[at].children, location, parts, depth + 1);
}

/// an anonymous harness's folders, one row each (the first listed, for a
/// folder listed twice), and the terminals in none, in Finder's order
fn anonymous(microspaces: &[MicrospaceInfo], terminals: &[Terminal]) -> Vec<NavNode> {
    let mut seen = HashSet::new();
    let mut nodes: Vec<NavNode> = microspaces
        .iter()
        .filter(|info| seen.insert(info.location.as_str()))
        .map(|info| {
            let name = match info.name.as_str() {
                "" => info.location.rsplit('/').next().unwrap_or_default(),
                name => name,
            };
            NavNode::microspace(&info.location, name)
        })
        .collect();
    nodes.extend(terminals.iter().map(|terminal| terminal_node(&terminal.session)));
    sort(&mut nodes);
    nodes
}

#[cfg(test)]
mod tests;
