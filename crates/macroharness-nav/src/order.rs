//! Finder's order of names, as macs sorts its rows
//! (`localizedStandardCompare`): letters without regard to case, and a run
//! of digits by its value, so `job-9` comes before `job-10`.
//!
//! Every list of nodes is one list in this order, by `label`, every kind
//! together, ties by `key` (131403); protocol.md's "The order" fixture is
//! the contract, checked here and by fx-scopekit. Starred agents come
//! first, before every other row, each part in that order (230656).

use std::cmp::Ordering;
use std::iter::Peekable;
use std::str::Chars;

use macroharness_wire::nav::NavNode;

/// one list of nodes in the tree's order: starred agents first, then by
/// label in Finder's order, every kind together, ties by key
pub fn sort(nodes: &mut [NavNode]) {
    nodes.sort_by(|a, b| {
        let label = || natural(&a.label, &b.label).then_with(|| a.key.cmp(&b.key));
        b.starred.0.cmp(&a.starred.0).then_with(label)
    });
}

/// `sort`, at every level of the tree
pub fn sort_tree(nodes: &mut [NavNode]) {
    sort(nodes);
    for node in nodes {
        sort_tree(&mut node.children);
    }
}

/// `a` against `b` in Finder's order; names it can't tell apart are
/// `Equal`, for the caller to break the tie
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        let order = match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (m, n) = (digits(&mut a), digits(&mut b));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                m.len().cmp(&n.len()).then_with(|| m.cmp(n))
            }
            (Some(x), Some(y)) => {
                a.next();
                b.next();
                x.to_lowercase().cmp(y.to_lowercase())
            }
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// the run of digits starting here
fn digits(chars: &mut Peekable<Chars<'_>>) -> String {
    let mut run = String::new();
    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
        run.push(digit);
    }
    run
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::*;

    /// protocol.md's order fixture: the names after its marker line, one
    /// per line, in the order every list of nodes takes
    fn fixture() -> Vec<&'static str> {
        let doc = include_str!("../../../docs/protocol.md");
        let marker = "The order fixture, one name per line, in order:";
        let after = doc.split_once(marker).expect("protocol.md has the order fixture").1;
        let block = after.split_once("```text\n").expect("the fixture's block").1;
        let block = block.split_once("```").expect("the fixture's block ends").0;
        block.lines().collect()
    }

    #[test]
    fn the_protocols_order_fixture_is_the_order_names_take() {
        let expected = fixture();
        assert!(expected.len() > 5, "{expected:?}");
        // reversed, and rotated, the sort gives the fixture back
        for start in 0..expected.len() {
            let mut names: Vec<&str> = expected.iter().rev().copied().collect();
            names.rotate_left(start);
            names.sort_by(|a, b| natural(a, b));
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn every_kind_sorts_together_by_label_then_key() {
        let mut nodes = vec![
            NavNode::file("ms", "zed.md", "zed.md", false),
            NavNode::agent("ms", "b", "notes", None),
            NavNode::directory("ms/docs", "docs"),
            NavNode::agent("ms", "a", "Notes", None),
            NavNode::agent("ms", "c", "apple", None)
                .with(vec![NavNode::reminder("ms", "r", "beta"), NavNode::shell("ms", "c", "s".into(), "1", "Alpha")]),
        ];
        sort_tree(&mut nodes);
        let keys: Vec<&str> = nodes.iter().map(|node| node.key.as_str()).collect();
        assert_eq!(keys, ["agent:ms|c", "ms/docs", "agent:ms|a", "agent:ms|b", "file:ms/zed.md"]);
        let under: Vec<&str> = nodes[0].children.iter().map(|node| node.label.as_str()).collect();
        assert_eq!(under, ["Alpha", "beta"]);
    }

    #[test]
    fn starred_agents_come_first_each_part_by_label() {
        let mut nodes = vec![
            NavNode::directory("ms/apps", "apps"),
            NavNode::agent("ms", "z", "zed", None).star(true),
            NavNode::agent("ms", "b", "bee", None),
            NavNode::file("ms", "a.md", "a.md", false),
            NavNode::agent("ms", "c", "Cat", None).star(true),
        ];
        sort(&mut nodes);
        let keys: Vec<&str> = nodes.iter().map(|node| node.key.as_str()).collect();
        assert_eq!(keys, ["agent:ms|c", "agent:ms|z", "file:ms/a.md", "ms/apps", "agent:ms|b"]);
    }

    #[test]
    fn names_sort_without_case_and_numbers_by_value() {
        let mut names = vec!["job-10", "Beta", "job-9", "alpha", "job-09x", "job"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["alpha", "Beta", "job", "job-9", "job-09x", "job-10"]);
        assert_eq!(natural("Notes", "notes"), Ordering::Equal);
    }
}
