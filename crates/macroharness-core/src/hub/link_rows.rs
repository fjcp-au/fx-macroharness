//! The tree's file rows that are symbolic links or Finder aliases: each gets
//! `link`, where it leads (`macroharness_spaces::leads`; the suite's design repo's
//! `docs/2026-12-05-link-arrow-design.md`; protocol.md's "Navigation tree").
//!
//! - **Which rows:** every file row of a level, and of a microspace's
//!   outline, at any depth; done after the rows are built, so only the rows
//!   sent are looked at
//! - **Found by key:** a row's key is its path from the root (`file:` and
//!   the path), so a row from the outline in a deeper folder is looked up
//!   where it is; each folder is walked once per pass
//! - **The key sent:** the original's own row's: a folder's path from the
//!   macrospace root (`.` the root), or `file:` and a file's; in an
//!   anonymous harness, under its folder's absolute path, as its keys are

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use macroharness_spaces::leads::{Lead, Leads};
use macroharness_wire::nav::{NavKind, NavLink, NavNode};
use macroharness_wire::walked::Dir;

/// marks file rows: the root's [`Leads`], and in an anonymous harness the
/// root's path as the keys hold it
pub(super) struct Marker<'a> {
    leads: &'a Leads,
    anonymous: Option<&'a Path>,
    folders: HashMap<PathBuf, Option<Dir>>,
}

impl<'a> Marker<'a> {
    pub(super) fn new(leads: &'a Leads, anonymous: Option<&'a Path>) -> Self {
        Self {
            leads,
            anonymous,
            folders: HashMap::new(),
        }
    }

    /// every file row in `nodes` and below them gets its `link`, or none
    pub(super) fn mark(&mut self, nodes: &mut [NavNode]) {
        for node in nodes {
            if node.kind == NavKind::File {
                node.link = self.lead(&node.key).map(|lead| nav_link(lead, self.anonymous));
            }
            self.mark(&mut node.children);
        }
    }

    /// where the file row keyed `key` leads, if it is a link or an alias
    fn lead(&mut self, key: &str) -> Option<Lead> {
        let path = key.strip_prefix("file:")?;
        let rel = match self.anonymous {
            Some(root) => Path::new(path).strip_prefix(root).ok()?,
            None => Path::new(path),
        };
        let name = rel.file_name()?;
        let parent = rel.parent().unwrap_or(Path::new("")).to_path_buf();
        let leads = self.leads;
        let folder = self.folders.entry(parent).or_insert_with_key(|parent| leads.folder(parent).ok());
        leads.of(folder.as_ref()?, name)
    }
}

/// a lead as the wire has it; `anonymous` the root's path as the keys hold
/// it, in an anonymous harness
pub(super) fn nav_link(lead: Lead, anonymous: Option<&Path>) -> NavLink {
    let folder = lead.inside.as_ref().is_some_and(|(_, folder)| *folder);
    let key = lead.inside.map(|(rel, folder)| {
        let path = match anonymous {
            Some(root) if rel == "." => root.display().to_string(),
            Some(root) => root.join(&rel).display().to_string(),
            None => rel,
        };
        if folder {
            path
        } else {
            format!("file:{path}")
        }
    });
    NavLink {
        to: lead.to.map(|to| to.display().to_string()),
        key,
        folder,
        gone: lead.gone,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lead(to: &str, inside: Option<(&str, bool)>, gone: bool) -> Lead {
        Lead {
            to: Some(PathBuf::from(to)),
            inside: inside.map(|(rel, folder)| (rel.to_owned(), folder)),
            gone,
        }
    }

    #[test]
    fn a_lead_inside_is_keyed_as_its_original_s_row() {
        let docs = nav_link(lead("/m/notes/docs", Some(("notes/docs", true)), false), None);
        assert_eq!(docs.key.as_deref(), Some("notes/docs"));
        assert!(docs.folder);
        let file = nav_link(lead("/m/a.md", Some(("a.md", false)), false), None);
        assert_eq!(file.key.as_deref(), Some("file:a.md"));
        assert!(!file.folder);
        let root = nav_link(lead("/m", Some((".", true)), false), None);
        assert_eq!(root.key.as_deref(), Some("."));
    }

    #[test]
    fn in_an_anonymous_harness_the_key_is_under_the_folder_s_path() {
        let at = Some(Path::new("/w/s"));
        let file = nav_link(lead("/w/s/a.md", Some(("a.md", false)), false), at);
        assert_eq!(file.key.as_deref(), Some("file:/w/s/a.md"));
        let root = nav_link(lead("/w/s", Some((".", true)), false), at);
        assert_eq!(root.key.as_deref(), Some("/w/s"));
    }

    #[test]
    fn a_lead_outside_or_gone_has_no_key() {
        let out = nav_link(lead("/elsewhere", None, false), None);
        assert_eq!((out.key, out.to.as_deref(), out.gone), (None, Some("/elsewhere"), false));
        let gone = nav_link(lead("/m/x", None, true), None);
        assert!(gone.gone && gone.key.is_none());
    }

    #[test]
    fn rows_are_marked_by_key_at_any_depth_and_the_rest_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("ms/docs")).unwrap();
        std::fs::write(root.join("ms/docs/a.md"), "").unwrap();
        std::os::unix::fs::symlink("docs/a.md", root.join("ms/latest")).unwrap();
        std::os::unix::fs::symlink("a.md", root.join("ms/docs/again")).unwrap();
        let leads = Leads::new(&root).unwrap();
        let mut nodes = vec![
            NavNode::file("ms", "latest", "latest", false),
            NavNode::file("ms", "docs/a.md", "a.md", false),
            NavNode::directory("ms/docs", "docs").with(vec![NavNode::file("ms", "docs/again", "again", false)]),
        ];
        Marker::new(&leads, None).mark(&mut nodes);
        assert_eq!(nodes[0].link.as_ref().and_then(|link| link.key.as_deref()), Some("file:ms/docs/a.md"));
        assert_eq!(nodes[1].link, None);
        assert_eq!(nodes[2].link, None);
        let again = nodes[2].children[0].link.as_ref().and_then(|link| link.key.as_deref());
        assert_eq!(again, Some("file:ms/docs/a.md"));
    }

    #[test]
    fn an_anonymous_harness_s_absolute_keys_are_looked_up_under_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("a.md"), "").unwrap();
        std::os::unix::fs::symlink("a.md", root.join("latest")).unwrap();
        let location = root.display().to_string();
        let leads = Leads::new(&root).unwrap();
        let mut nodes = vec![NavNode::file(&location, "latest", "latest", false)];
        Marker::new(&leads, Some(&root)).mark(&mut nodes);
        let key = nodes[0].link.as_ref().and_then(|link| link.key.clone());
        assert_eq!(key, Some(format!("file:{location}/a.md")));
    }
}
