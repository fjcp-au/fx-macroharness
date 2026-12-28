use macroharness_wire::nav::NavKind;
use serde_json::json;

use super::*;

const AT: &str = "maha";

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

/// an agent of `AT`, its stamp its id, its name `short`
fn convo(id: &str, short: &str) -> ConversationInfo {
    ConversationInfo {
        location: AT.to_owned(),
        id: id.to_owned(),
        stamp: id.to_owned(),
        short: short.to_owned(),
        ..Default::default()
    }
}

/// `convo`, its package at `package`
fn packaged(id: &str, package: &str) -> ConversationInfo {
    ConversationInfo { package: Some(package.to_owned()), ..convo(id, id) }
}

/// `convo`, run by `session`
fn running(convo: ConversationInfo, session: &str) -> ConversationInfo {
    ConversationInfo { session: Some(session.to_owned()), ..convo }
}

fn live(session: &str) -> Live {
    Live { session: session.to_owned(), shells: Vec::new() }
}

fn shell(name: &str, label: Option<&str>) -> ShellInfo {
    serde_json::from_value(json!({"name": name, "sandboxed": true, "busy": false, "label": label})).unwrap()
}

fn prompt(id: &str, stamp: &str, label: &str, text: &str) -> ScheduledPrompt {
    ScheduledPrompt {
        id: id.to_owned(),
        stamp: stamp.to_owned(),
        label: label.to_owned(),
        prompt: text.to_owned(),
        ..Default::default()
    }
}

fn rows(conversations: &[ConversationInfo], live: &[Live], prompts: &[ScheduledPrompt], open: &[OpenFile]) -> Vec<NavNode> {
    microspace(&Microspace { location: AT, conversations, live, prompts, open, terminals: &[] })
}

#[test]
fn a_terminal_sits_at_its_folder_among_the_agents() {
    let terminals = [
        Terminal { session: "s3".into(), at: ".".into() },
        Terminal { session: "s4".into(), at: "docs/notes".into() },
        Terminal { session: "s5".into(), at: "docs".into() },
    ];
    let conversations = [packaged("x", "docs/x.agent"), convo("t", "tester")];
    let input = Microspace { location: AT, conversations: &conversations, live: &[], prompts: &[], open: &[], terminals: &terminals };
    let nodes = microspace(&input);
    assert_eq!(
        outline(&nodes),
        ["maha/docs", "  maha/docs/notes", "    terminal:s4", "  terminal:s5", "  agent:maha|x", "terminal:s3", "agent:maha|t"]
    );
    assert_eq!(nodes[1].kind, NavKind::Terminal);
    assert_eq!(nodes[1].label, "Shell 3");
}

/// 153920: a live session's home and working directory place no row; an
/// agent with no package sits at the root
#[test]
fn an_agent_sits_at_its_packages_folder_else_the_root() {
    let conversations = [
        running(packaged("a", "docs/a.agent"), "s-a"),
        running(convo("b", "b"), "s-b"),
        running(convo("c", "c"), "s-c"),
        convo("d", "d"),
        running(convo("e", "e"), "s-e"),
    ];
    let live = [live("s-a"), live("s-b"), live("s-c"), live("s-e")];
    let nodes = rows(&conversations, &live, &[], &[]);
    assert_eq!(
        outline(&nodes),
        ["agent:maha|b", "agent:maha|c", "agent:maha|d", "maha/docs", "  agent:maha|a", "agent:maha|e"]
    );
}

/// the label of the node keyed `key` among `nodes` and their children
fn label_of(nodes: &[NavNode], key: &str) -> Option<String> {
    nodes.iter().find_map(|node| match node.key == key {
        true => Some(node.label.clone()),
        false => label_of(&node.children, key),
    })
}

/// 153920: an agent's label is its package's folder name, whatever its
/// listed name; one with no package keeps its listed name
#[test]
fn an_agents_label_is_its_package_folders_name() {
    // the suffix in force (the tests' own under the `inside` profile)
    let package = |name: &str| format!("docs/{}", locations::package_name(name));
    let named = ConversationInfo { short: "Old name".to_owned(), ..packaged("e", &package("engineer")) };
    let file = ConversationInfo {
        about: Some(ConversationAbout::Package("notes.md".to_owned())),
        short: "docs/notes.md".to_owned(),
        ..packaged("n", &package("notes.md"))
    };
    let nodes = rows(&[named, file, convo("t", "tester")], &[], &[], &[]);
    let labels: Vec<Option<String>> = ["agent:maha|e", "agent:maha|n", "agent:maha|t"].iter().map(|key| label_of(&nodes, key)).collect();
    assert_eq!(labels, [Some("engineer".to_owned()), Some("notes.md".to_owned()), Some("tester".to_owned())]);
}

#[test]
fn an_inactive_agent_sits_at_its_packages_folder() {
    let nodes = rows(&[packaged("x", "docs/notes/x.agent"), packaged("y", "y.agent")], &[], &[], &[]);
    assert_eq!(outline(&nodes), ["maha/docs", "  maha/docs/notes", "    agent:maha|x", "agent:maha|y"]);
    assert_eq!(nodes[0].kind, NavKind::Directory);
    assert_eq!(nodes[0].children[0].label, "notes");
}

/// 105022: a package in an `agents/` folder sits at the folder above it
#[test]
fn an_agent_in_an_agents_folder_sits_at_its_owner() {
    let nodes = rows(&[packaged("x", "docs/agents/x.agent"), packaged("y", "agents/y.agent")], &[], &[], &[]);
    assert_eq!(outline(&nodes), ["maha/docs", "  agent:maha|x", "agent:maha|y"]);
}

#[test]
fn directory_keys_run_from_the_macrospace_root() {
    let at = |location: &str| {
        let conversations = [ConversationInfo { location: location.to_owned(), ..packaged("x", "docs/x.agent") }];
        let nodes = microspace(&Microspace { location, conversations: &conversations, live: &[], prompts: &[], open: &[], terminals: &[] });
        nodes[0].key.clone()
    };
    assert_eq!(at("fx-agents/maha"), "fx-agents/maha/docs");
    assert_eq!(at("."), "docs");
}

#[test]
fn an_agents_rows_keys_name_its_microspace() {
    let at = |location: &str| {
        let conversations = [ConversationInfo { location: location.to_owned(), ..running(convo("x", "x"), "s") }];
        let mut one = live("s");
        one.shells = vec![shell("1", None)];
        let prompts = [prompt("r1", "x", "", "hi")];
        let nodes = microspace(&Microspace { location, conversations: &conversations, live: &[one], prompts: &prompts, open: &[], terminals: &[] });
        outline(&nodes)
    };
    assert_eq!(at("fx-agents/maha"), ["agent:fx-agents/maha|x", "  shell:fx-agents/maha|x/1", "  reminder:fx-agents/maha|r1"]);
    // the root microspace's key is `.`
    assert_eq!(at("."), ["agent:.|x", "  shell:.|x/1", "  reminder:.|r1"]);
}

#[test]
fn a_file_agent_sits_under_its_file() {
    let beside = ConversationInfo {
        about: Some(ConversationAbout::Package("notes.md".to_owned())),
        lost: true,
        ..packaged("n", "docs/notes.md.agent")
    };
    let about = serde_json::from_value(json!({"kind": "file", "path": "plan.md", "orphaned": true})).unwrap();
    let old = ConversationInfo { about: Some(ConversationAbout::Old(about)), ..convo("p", "plan") };
    let kept = ConversationInfo {
        about: Some(ConversationAbout::Package("todo.md".to_owned())),
        ..packaged("t", "todo.md.agent")
    };
    let nodes = rows(&[beside, old, kept], &[], &[], &[]);
    assert_eq!(
        outline(&nodes),
        [
            "maha/docs",
            "  file:maha/docs/notes.md",
            "    agent:maha|n",
            "file:maha/plan.md",
            "  agent:maha|p",
            "file:maha/todo.md",
            "  agent:maha|t"
        ]
    );
    let gone: Vec<bool> = [&nodes[0].children[0], &nodes[1], &nodes[2]].iter().map(|node| node.gone).collect();
    assert_eq!(gone, [true, true, false]);
    assert_eq!(nodes[1].path.as_deref(), Some("plan.md"));
}

#[test]
fn a_viewers_file_shares_its_node_with_the_files_agent() {
    let agent = ConversationInfo {
        about: Some(ConversationAbout::Package("notes.md".to_owned())),
        ..packaged("n", "docs/notes.md.agent")
    };
    let open = [
        OpenFile { path: "docs/notes.md".to_owned(), gone: false },
        OpenFile { path: "readme.md".to_owned(), gone: true },
    ];
    let nodes = rows(&[agent], &[], &[], &open);
    assert_eq!(outline(&nodes), ["maha/docs", "  file:maha/docs/notes.md", "    agent:maha|n", "file:maha/readme.md"]);
    assert!(nodes[1].gone);
}

#[test]
fn an_agents_shells_and_reminders_are_one_list_by_label() {
    let copy = ConversationInfo { copy: true, stamp: "a".to_owned(), ..running(convo("a-copy", "copy"), "s-copy") };
    let conversations = [running(convo("a", "a"), "s-a"), copy];
    let mut one = live("s-a");
    one.shells = vec![shell("1", Some("build")), shell("!", None)];
    let mut two = live("s-copy");
    two.shells = vec![shell("1", None)];
    let prompts = [prompt("r1", "a", "standup", "say hi"), prompt("r2", "a", "", "check mail\nthen reply"), prompt("r3", "b", "", "x")];
    let nodes = rows(&conversations, &[one, two], &prompts, &[]);
    assert_eq!(
        outline(&nodes),
        [
            "agent:maha|a",
            "  shell:maha|a/!",
            "  shell:maha|a/1",
            "  reminder:maha|r2",
            "  reminder:maha|r1",
            "agent:maha|a-copy",
            "  shell:maha|a-copy/1"
        ]
    );
    let labels: Vec<&str> = nodes[0].children.iter().map(|node| node.label.as_str()).collect();
    assert_eq!(labels, ["!", "build", "check mail", "standup"]);
    assert_eq!(nodes[0].children[0].session.as_deref(), Some("s-a"));
}

#[test]
fn starred_agents_go_first_then_by_name_and_active_does_not_count() {
    let conversations = [
        convo("j10", "job10"),
        convo("j9", "job9"),
        ConversationInfo { starred: true, ..convo("s", "star") },
        running(convo("z", "zed"), "s-z"),
        ConversationInfo { active_elsewhere: true, ..convo("e", "Echo") },
        ConversationInfo { starred: true, ..running(convo("y", "yak"), "s-y") },
    ];
    let nodes = rows(&conversations, &[], &[], &[]);
    assert_eq!(
        outline(&nodes),
        ["agent:maha|s", "agent:maha|y", "agent:maha|e", "agent:maha|j9", "agent:maha|j10", "agent:maha|z"]
    );
}

#[test]
fn a_starred_agent_goes_before_the_directories_and_files_beside_it() {
    let conversations = [
        ConversationInfo { starred: true, ..packaged("zz", "zz.agent") },
        packaged("aa", "aa.agent"),
        packaged("d9", "docs9/d9.agent"),
    ];
    let open = [OpenFile { path: "a.md".to_owned(), gone: false }];
    let nodes = rows(&conversations, &[], &[], &open);
    let top: Vec<&str> = nodes.iter().map(|node| node.key.as_str()).collect();
    assert_eq!(top, ["agent:maha|zz", "file:maha/a.md", "agent:maha|aa", "maha/docs9"]);
}

#[test]
fn agents_directories_and_files_are_one_list_in_finders_order() {
    let conversations = [packaged("d10", "Docs10/d10.agent"), packaged("d9", "docs9/d9.agent"), packaged("zz", "zz.agent")];
    let open = [
        OpenFile { path: "b.md".to_owned(), gone: false },
        OpenFile { path: "a.md".to_owned(), gone: false },
    ];
    let nodes = rows(&conversations, &[], &[], &open);
    let top: Vec<&str> = nodes.iter().map(|node| node.key.as_str()).collect();
    assert_eq!(top, ["file:maha/a.md", "file:maha/b.md", "maha/docs9", "maha/Docs10", "agent:maha|zz"]);
}

#[test]
fn another_microspaces_agents_are_left_out() {
    let elsewhere = ConversationInfo { location: "arch".to_owned(), ..convo("x", "x") };
    assert_eq!(outline(&rows(&[elsewhere, convo("m", "m")], &[], &[], &[])), ["agent:maha|m"]);
}

/// the package folder name in force (the tests' own under the `inside` profile)
fn pkg(slug: &str) -> String {
    locations::package_name(slug)
}

fn open_at(path: &str) -> OpenFile {
    OpenFile { path: path.to_owned(), gone: false }
}

/// 023238: a file open inside an agent package makes no folder and no file
/// row, so the agent shows once
#[test]
fn a_file_open_inside_an_agent_package_has_no_row() {
    let package = format!("docs/{}", pkg("x"));
    let open = [open_at(&format!("{package}/conversation/segments")), open_at("docs/notes.md")];
    let nodes = rows(&[packaged("x", &package)], &[], &[], &open);
    assert_eq!(outline(&nodes), ["maha/docs", "  file:maha/docs/notes.md", "  agent:maha|x"]);
}

#[test]
fn a_nested_package_hides_its_open_files_too() {
    let inner = format!("{}/{}/x", pkg("a"), pkg("b"));
    let nodes = rows(&[], &[], &[], &[open_at(&inner)]);
    assert!(nodes.is_empty());
}

#[test]
fn a_file_named_like_a_package_is_still_shown() {
    let open = [open_at(&format!("docs/{}", pkg("notes"))), open_at(&format!("docs/my{}.md", pkg("")))];
    let nodes = rows(&[], &[], &[], &open);
    assert_eq!(
        outline(&nodes),
        [
            "maha/docs".to_owned(),
            format!("  file:maha/docs/my{}.md", pkg("")),
            format!("  file:maha/docs/{}", pkg("notes")),
        ]
    );
}

/// 023238: a shell in a package sits at the folder above it, and one at a
/// package in the root sits at the root
#[test]
fn a_terminal_in_a_package_sits_above_it() {
    let terminals = [
        Terminal { session: "s1".into(), at: format!("docs/{}", pkg("x")) },
        Terminal { session: "s2".into(), at: format!("docs/{}/conversation", pkg("x")) },
        Terminal { session: "s3".into(), at: pkg("y") },
    ];
    let input = Microspace { location: AT, conversations: &[], live: &[], prompts: &[], open: &[], terminals: &terminals };
    assert_eq!(outline(&microspace(&input)), ["maha/docs", "  terminal:s1", "  terminal:s2", "terminal:s3"]);
}
