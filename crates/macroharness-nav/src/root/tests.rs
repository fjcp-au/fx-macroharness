use macroharness_wire::nav::ROOT_MICROSPACE_KEY;
use macroharness_wire::wire::Outbound;

use super::*;

/// the tree as lines: each node's key, indented two spaces a level
fn outline(nodes: &[NavNode]) -> Vec<String> {
    fn walk(nodes: &[NavNode], depth: usize, lines: &mut Vec<String>) {
        for node in nodes {
            lines.push(format!("{}{}", "  ".repeat(depth), node.key));
            walk(&node.children, depth + 1, lines);
        }
    }
    let mut lines = Vec::new();
    walk(nodes, 0, &mut lines);
    lines
}

fn info(location: &str, name: &str) -> MicrospaceInfo {
    MicrospaceInfo { location: location.to_owned(), name: name.to_owned(), ..Default::default() }
}

#[test]
fn folders_nest_each_level_in_finders_order() {
    let rows = [
        info("notes", "notes"),
        info("fx-agents/maha", "maha"),
        info("Apps", "Apps"),
        info("fx-agents/arch", "arch"),
        info("fx-agents/job10", "job10"),
        info("fx-agents/job9/inner", "inner"),
    ];
    let nodes = root(Harness::Macrospace, &rows, &[]);
    assert_eq!(
        outline(&nodes),
        [
            "Apps",
            "fx-agents",
            "  fx-agents/arch",
            "  fx-agents/job9",
            "    fx-agents/job9/inner",
            "  fx-agents/job10",
            "  fx-agents/maha",
            "notes"
        ]
    );
    assert_eq!(nodes[1].kind, NavKind::Folder);
    assert_eq!(nodes[1].label, "fx-agents");
    assert_eq!(nodes[1].children[0].kind, NavKind::Microspace);
    assert_eq!(nodes[1].children[0].label, "arch");
}

#[test]
fn the_tree_matches_the_protocols_nav_root_example() {
    let rows = [info("apps/macs", "macs"), info("notes", "notes")];
    let line = Outbound::NavRoot { nodes: root(Harness::Macrospace, &rows, &[]) }.to_line();
    let doc = include_str!("../../../../docs/protocol.md");
    assert!(doc.contains(&line), "protocol.md's nav-root example differs from {line}");
}

#[test]
fn rows_outside_the_root_are_left_out() {
    let rows = [info("/home/user/scratch", "scratch"), info("maha", "maha"), info("maha", "maha")];
    assert_eq!(outline(&root(Harness::Macrospace, &rows, &[])), ["maha"]);
}

#[test]
fn a_root_that_is_a_microspace_is_a_row_named_for_it_sorted_with_the_rest() {
    let rows = [info("notes", "notes"), info(".", "home"), info("apps/macs", "macs")];
    let terminals = [terminal("s1", "Downloads")];
    let nodes = root(Harness::Macrospace, &rows, &terminals);
    assert_eq!(
        outline(&nodes),
        ["apps", "  apps/macs", "Downloads", "  terminal:s1", ROOT_MICROSPACE_KEY, "notes"]
    );
    let home = &nodes[2];
    assert_eq!(home.kind, NavKind::Microspace);
    assert_eq!(home.label, "home");
    assert_eq!(home.location.as_deref(), Some(ROOT));
    assert_eq!(home.children, []);
}

#[test]
fn the_scratch_window_puts_the_shared_scratch_last() {
    let rows = [info(WORD, WORD), info("today", "today"), info("ideas", "ideas")];
    assert_eq!(outline(&root(Harness::Scratch, &rows, &[])), ["ideas", "today", WORD]);
}

#[test]
fn an_anonymous_harness_sorts_its_folders_by_name() {
    let rows = [info("/b/Zed", "Zed"), info("/a/notes10", ""), info("/c/notes9", "notes9"), info("/a/notes10", "")];
    let nodes = root(Harness::Anonymous, &rows, &[]);
    assert_eq!(outline(&nodes), ["/c/notes9", "/a/notes10", "/b/Zed"]);
    assert_eq!(nodes[1].label, "notes10");
}

#[test]
fn an_anonymous_folder_listed_twice_keeps_its_first_row() {
    let rows = [info("/a/notes", "notes"), info("/a/notes", "zzz")];
    let nodes = root(Harness::Anonymous, &rows, &[]);
    assert_eq!(outline(&nodes), ["/a/notes"]);
    assert_eq!(nodes[0].label, "notes");
}

fn terminal(session: &str, at: &str) -> Terminal {
    Terminal { session: session.to_owned(), at: at.to_owned() }
}

#[test]
fn a_terminal_in_no_microspace_sits_at_its_folder() {
    let rows = [info("fx-agents/maha", "maha"), info("notes", "notes")];
    let terminals = [terminal("s2", "fx-agents"), terminal("s10", "."), terminal("s3", "Downloads/old")];
    let nodes = root(Harness::Macrospace, &rows, &terminals);
    assert_eq!(
        outline(&nodes),
        [
            "Downloads",
            "  Downloads/old",
            "    terminal:s3",
            "fx-agents",
            "  fx-agents/maha",
            "  terminal:s2",
            "notes",
            "terminal:s10"
        ]
    );
    assert_eq!(nodes[0].kind, NavKind::Folder);
    assert_eq!(nodes[3].label, "Shell 10");
}

#[test]
fn an_anonymous_harness_puts_its_other_terminals_at_the_top() {
    let rows = [info("/a/notes", "notes")];
    let nodes = root(Harness::Anonymous, &rows, &[terminal("s1", "/tmp")]);
    assert_eq!(outline(&nodes), ["/a/notes", "terminal:s1"]);
}
