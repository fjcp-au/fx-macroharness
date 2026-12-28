use std::collections::{BTreeSet, HashSet};

use macroharness_wire::nav::{NavKind, NavNode, LEVEL_CAP};

use super::{level, At, Entry, Level, LevelInput};

fn set(items: &[&str]) -> HashSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn ignored(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn keys(level: &Level) -> Vec<&str> {
    level.nodes.iter().map(|node| node.key.as_str()).collect()
}

fn build(
    at: At<'_>,
    outline: &[NavNode],
    entries: &[Entry],
    microspaces: &HashSet<String>,
    ignored: &BTreeSet<String>,
    show_hidden: bool,
) -> Level {
    level(&LevelInput {
        at,
        outline,
        entries,
        microspaces,
        ignored,
        show_hidden,
    })
}

fn in_app(path: Option<&str>) -> At<'_> {
    At::Microspace {
        location: "app",
        path,
    }
}

#[test]
fn the_root_lists_its_folders_microspaces_and_files_in_order() {
    let entries = [
        Entry::file("todo.md"),
        Entry::dir("notes"),
        Entry::dir("Archive"),
        Entry::file("link-to-docs"),
    ];
    let got = build(At::Folder("."), &[], &entries, &set(&["notes"]), &ignored(&[]), false);
    assert_eq!(keys(&got), ["Archive", "file:link-to-docs", "notes", "file:todo.md"]);
    assert_eq!(got.nodes[0].kind, NavKind::Folder);
    assert_eq!(got.nodes[1].kind, NavKind::File);
    assert_eq!(got.nodes[2].kind, NavKind::Microspace);
    assert_eq!(got.nodes[2].location.as_deref(), Some("notes"));
    assert_eq!(got.more, 0);
}

#[test]
fn a_microspace_lists_directories_and_files_keyed_from_the_macrospace_root() {
    let entries = [Entry::dir("docs"), Entry::file("README.md"), Entry::dir("inner")];
    let at = At::Microspace {
        location: "work/app",
        path: None,
    };
    let microspaces = set(&["work/app", "work/app/inner"]);
    let got = build(at, &[], &entries, &microspaces, &ignored(&[]), false);
    assert_eq!(keys(&got), ["work/app/docs", "work/app/inner", "file:work/app/README.md"]);
    assert_eq!(got.nodes[0].kind, NavKind::Directory);
    assert_eq!(got.nodes[1].kind, NavKind::Microspace);
    assert_eq!(got.nodes[2].path.as_deref(), Some("README.md"));

    let deeper = At::Microspace {
        location: "work/app",
        path: Some("docs"),
    };
    let got = build(deeper, &[], &[Entry::file("design.md")], &microspaces, &ignored(&[]), false);
    assert_eq!(keys(&got), ["file:work/app/docs/design.md"]);
    assert_eq!(got.nodes[0].path.as_deref(), Some("docs/design.md"));
}

#[test]
fn an_agent_package_is_never_listed() {
    let entries = [Entry::dir(&pkg("2026-12-01-reading")), Entry::file("notes.md")];
    let got = build(in_app(None), &[], &entries, &set(&["app"]), &ignored(&[]), true);
    assert_eq!(keys(&got), ["file:app/notes.md"]);
}

#[test]
fn the_outline_row_wins_keeping_an_agents_rows_but_not_a_folders() {
    let agent = NavNode::agent("app", "a1", "reader", Some("s3".into()))
        .with(vec![NavNode::shell("app", "a1", "s3".into(), "build", "build")]);
    let file = NavNode::file("app", "plan.md", "plan.md", false)
        .with(vec![NavNode::agent("app", "a2", "editor", None)]);
    let docs = NavNode::directory("app/docs", "docs")
        .with(vec![NavNode::file("app", "docs/x.md", "x.md", false)]);
    let outline = [agent, file, docs];
    let entries = [Entry::file("plan.md"), Entry::dir("docs"), Entry::file("z.md")];
    let got = build(in_app(None), &outline, &entries, &set(&["app"]), &ignored(&[]), false);
    assert_eq!(keys(&got), ["app/docs", "file:app/plan.md", "agent:app|a1", "file:app/z.md"]);
    assert!(got.nodes[0].children.is_empty());
    assert_eq!(got.nodes[1].children.len(), 1);
    assert_eq!(got.nodes[2].children.len(), 1);
}

#[test]
fn a_starred_agent_stays_first_among_the_disk_rows() {
    let outline = [NavNode::agent("app", "a1", "zed", None).star(true)];
    let entries = [Entry::dir("docs"), Entry::file("a.md")];
    let got = build(in_app(None), &outline, &entries, &set(&["app"]), &ignored(&[]), false);
    assert_eq!(keys(&got), ["agent:app|a1", "file:app/a.md", "app/docs"]);
}

#[test]
fn hidden_rows_are_left_out_unless_shown_and_outline_rows_marked() {
    let outline = [NavNode::file("app", ".env", ".env", false)];
    let entries = [
        Entry::file(".env"),
        Entry::dir(".git"),
        Entry::dir("target"),
        Entry::file("main.rs"),
        Entry::file("build.log"),
    ];
    let quiet = ignored(&["app/target", "app/build.log"]);
    let microspaces = set(&["app"]);

    let shut = build(in_app(None), &outline, &entries, &microspaces, &quiet, false);
    assert_eq!(keys(&shut), ["file:app/.env", "file:app/main.rs"]);
    assert!(shut.nodes[0].hidden);
    assert!(!shut.nodes[1].hidden);

    let shown = build(in_app(None), &outline, &entries, &microspaces, &quiet, true);
    assert_eq!(
        keys(&shown),
        ["file:app/.env", "app/.git", "file:app/build.log", "file:app/main.rs", "app/target"]
    );
    let hidden: Vec<bool> = shown.nodes.iter().map(|node| node.hidden).collect();
    assert_eq!(hidden, [true, true, true, false, true]);
}

#[test]
fn anything_under_an_ignored_or_dot_folder_is_hidden() {
    let microspaces = set(&["app"]);
    let entries = [Entry::file("app-bin")];
    let under = build(
        in_app(Some("target/debug")),
        &[],
        &entries,
        &microspaces,
        &ignored(&["app/target"]),
        true,
    );
    assert!(under.nodes[0].hidden);

    let entries = [Entry::file("ci.yml")];
    let dotted = build(in_app(Some(".github")), &[], &entries, &microspaces, &ignored(&[]), false);
    assert!(dotted.nodes.is_empty());
}

#[test]
fn a_microspace_in_a_dot_folder_shows_its_own_rows() {
    let at = At::Microspace {
        location: ".hidden/app",
        path: None,
    };
    let entries = [Entry::file("main.rs")];
    let got = build(at, &[], &entries, &set(&[".hidden/app"]), &ignored(&[]), false);
    assert_eq!(keys(&got), ["file:.hidden/app/main.rs"]);
    assert!(!got.nodes[0].hidden);
}

#[test]
fn a_microspace_at_the_macrospace_root_hides_its_dot_files() {
    let at = At::Microspace {
        location: ".",
        path: None,
    };
    let entries = [Entry::file(".env"), Entry::file("main.rs")];
    let got = build(at, &[], &entries, &set(&["."]), &ignored(&[]), false);
    assert_eq!(keys(&got), ["file:main.rs"]);
}

#[test]
fn the_cap_cuts_disk_rows_never_the_outlines() {
    let names: Vec<String> = (0..LEVEL_CAP + 20).map(|n| format!("f{n:03}.md")).collect();
    let entries: Vec<Entry> = names.iter().map(|name| Entry::file(name)).collect();
    let outline = [
        NavNode::agent("app", "a1", "zz-agent", None),
        NavNode::file("app", "f119.md", "f119.md", false),
        NavNode::terminal("s9".into(), "Shell 9"),
    ];
    let got = build(in_app(None), &outline, &entries, &set(&["app"]), &ignored(&[]), false);
    assert_eq!(got.nodes.len(), LEVEL_CAP);
    // one disk name is the outline's file: 119 disk rows, room for 97
    assert_eq!(got.more, 22);
    let kept = keys(&got);
    assert!(kept.contains(&"agent:app|a1"));
    assert!(kept.contains(&"file:app/f119.md"));
    assert!(kept.contains(&"terminal:s9"));
    assert!(kept.contains(&"file:app/f096.md"));
    assert!(!kept.contains(&"file:app/f097.md"));
}

fn pkg(slug: &str) -> String {
    microprotocol_util::locations::package_name(slug)
}

#[test]
fn the_package_rules_follow_the_suffix_in_force() {
    use super::{above_package, inside_package, is_package};
    assert!(is_package(&pkg("x")));
    assert!(!is_package("notes.md"));
    assert!(!is_package("agent"));
    assert!(inside_package(&format!("docs/{}/conversation/segments", pkg("x"))));
    assert!(inside_package(&format!("{}/f", pkg("x"))));
    assert!(!inside_package(&pkg("x")));
    assert!(!inside_package(&format!("docs/{}", pkg("notes"))));
    assert!(!inside_package("docs/notes.md"));
    assert!(!inside_package("notes.md"));
    let x = pkg("x");
    assert_eq!(above_package(&format!("docs/{x}")), Some("docs"));
    assert_eq!(above_package(&format!("docs/{x}/conversation")), Some("docs"));
    assert_eq!(above_package("docs"), Some("docs"));
    assert_eq!(above_package(&x), None);
}
