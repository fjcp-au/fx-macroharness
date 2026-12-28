//! The terminals' rows (protocol.md, "Levels"; the suite's design repo's
//! `docs/2026-12-04-tree-on-expand-design.md`, "The wire"): a terminal
//! session sits at its working directory while that is inside the
//! macrospace, else at the folder it was started in; the hub says which.
//!
//! - **In a microspace:** under the deepest microspace holding it, in that
//!   microspace's rows, with the directories on the way ([`crate::microspace`])
//! - **In a root that is a microspace itself, and no other:** in the root
//!   microspace's rows, as above, so it shows with its agents
//! - **Elsewhere:** in `nav-root`, with the folders on the way
//!   ([`crate::root`]); an anonymous harness's at the top
//! - **The label** is `Shell N`, `N` the session's number: for the order
//!   only, as an app draws its own title

use std::collections::BTreeMap;

use macroharness_wire::nav::NavNode;
use macroharness_wire::wire::SessionId;
use microprotocol_util::workdir::ROOT;

/// a terminal session, and where it sits
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub session: SessionId,
    /// a path from the macrospace root (`.` the root); in an anonymous
    /// harness, absolute. Once [`split`], a path from its microspace's root
    pub at: String,
}

/// a terminal's row, labelled `Shell N` by its session's number
pub fn terminal_node(session: &str) -> NavNode {
    let number = session.strip_prefix('s').unwrap_or(session);
    NavNode::terminal(session.to_owned(), format!("Shell {number}"))
}

/// the microspace holding `at` (the deepest of `locations`), and `at` as a
/// path from its root (`.` the root itself)
pub fn holder<'a>(locations: &'a [String], at: &str) -> Option<(&'a str, String)> {
    locations
        .iter()
        .filter(|location| location.as_str() != ROOT)
        .filter_map(|location| {
            let inner = if at == location.as_str() {
                ROOT.to_owned()
            } else {
                at.strip_prefix(location.as_str())?.strip_prefix('/')?.to_owned()
            };
            Some((location.as_str(), inner))
        })
        .max_by_key(|(location, _)| location.len())
}

/// the terminals by where they sit: those inside a microspace by its
/// location, each `at` now from that microspace's root; the rest as given,
/// unless the root is a microspace itself (`.` in `locations`): then those
/// inside the macrospace are its own, `at` already a path from its root
pub fn split(
    terminals: &[Terminal],
    locations: &[String],
) -> (Vec<Terminal>, BTreeMap<String, Vec<Terminal>>) {
    let root_microspace = locations.iter().any(|location| location == ROOT);
    let mut outside = Vec::new();
    let mut inside: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
    for terminal in terminals {
        match holder(locations, &terminal.at) {
            Some((location, at)) => inside.entry(location.to_owned()).or_default().push(Terminal {
                session: terminal.session.clone(),
                at,
            }),
            None if root_microspace && !terminal.at.starts_with('/') => {
                inside.entry(ROOT.to_owned()).or_default().push(terminal.clone());
            }
            None => outside.push(terminal.clone()),
        }
    }
    (outside, inside)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(session: &str, at: &str) -> Terminal {
        Terminal {
            session: session.to_owned(),
            at: at.to_owned(),
        }
    }

    #[test]
    fn a_terminal_is_labelled_by_its_sessions_number() {
        let node = terminal_node("s7");
        assert_eq!(node.key, "terminal:s7");
        assert_eq!(node.label, "Shell 7");
        assert_eq!(node.session.as_deref(), Some("s7"));
    }

    #[test]
    fn a_terminal_goes_to_the_deepest_microspace_holding_it() {
        let locations: Vec<String> = ["work", "work/app", "notes"].map(str::to_owned).to_vec();
        let terminals = [
            at("s1", "work/app/src"),
            at("s2", "work"),
            at("s3", "workshop/tools"),
            at("s4", "."),
            at("s5", "work/other"),
        ];
        let (outside, inside) = split(&terminals, &locations);
        assert_eq!(outside, [at("s3", "workshop/tools"), at("s4", ".")]);
        assert_eq!(inside["work/app"], [at("s1", "src")]);
        assert_eq!(inside["work"], [at("s2", "."), at("s5", "other")]);
        assert!(!inside.contains_key("notes"));
    }

    #[test]
    fn a_root_that_is_a_microspace_holds_the_terminals_no_other_one_does() {
        let locations: Vec<String> = [".", "work"].map(str::to_owned).to_vec();
        let terminals = [
            at("s1", "work/src"),
            at("s2", "docs"),
            at("s3", "."),
            at("s4", "/elsewhere"),
        ];
        let (outside, inside) = split(&terminals, &locations);
        assert_eq!(outside, [at("s4", "/elsewhere")]);
        assert_eq!(inside["work"], [at("s1", "src")]);
        assert_eq!(inside["."], [at("s2", "docs"), at("s3", ".")]);
    }

    #[test]
    fn an_anonymous_harness_matches_absolute_folders() {
        let locations = vec!["/home/me/code".to_owned()];
        assert_eq!(
            holder(&locations, "/home/me/code/app"),
            Some(("/home/me/code", "app".to_owned()))
        );
        assert_eq!(holder(&locations, "/home/me/codex"), None);
    }
}
