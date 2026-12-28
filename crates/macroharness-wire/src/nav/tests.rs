use super::*;
use crate::wire::Outbound;

/// docs/protocol.md's example, "Navigation tree": scki's contract, so each
/// line must be in the doc as written, and read back as these builders make it
const ROOT_LINE: &str = r#"{"type":"nav-root","nodes":[{"key":"apps","kind":"folder","label":"apps","children":[{"key":"apps/macs","kind":"microspace","label":"macs","children":[],"location":"apps/macs"}]},{"key":"notes","kind":"microspace","label":"notes","children":[],"location":"notes"}]}"#;
const MICROSPACE_LINE: &str = r#"{"type":"nav-microspace","location":"notes","nodes":[{"key":"notes/docs","kind":"directory","label":"docs","children":[{"key":"file:notes/docs/plan.md","kind":"file","label":"plan.md","children":[{"key":"agent:notes|2026-12-02-140000+1100","kind":"agent","label":"plan.md","children":[],"id":"2026-12-02-140000+1100"}],"path":"docs/plan.md"}]},{"key":"agent:notes|2026-12-03-090000+1100-engineer","kind":"agent","label":"engineer","children":[{"key":"shell:notes|2026-12-03-090000+1100-engineer/build","kind":"shell","label":"build","children":[],"session":"s4","shell":"build"},{"key":"reminder:notes|p1","kind":"reminder","label":"nightly check","children":[],"id":"p1"}],"id":"2026-12-03-090000+1100-engineer","session":"s4"}]}"#;

fn example_root() -> Outbound {
    Outbound::NavRoot {
        nodes: vec![
            NavNode::folder("apps", "apps").with(vec![NavNode::microspace("apps/macs", "macs")]),
            NavNode::microspace("notes", "notes"),
        ],
    }
}

fn example_microspace() -> Outbound {
    let engineer = "2026-12-03-090000+1100-engineer";
    // unnamed, so its label is its file's name, as its listing's `short`
    let plan = NavNode::agent("notes", "2026-12-02-140000+1100", "plan.md", None);
    Outbound::NavMicrospace {
        location: "notes".into(),
        // one list in Finder's order: `docs` before `engineer`
        nodes: vec![
            NavNode::directory("notes/docs", "docs")
                .with(vec![NavNode::file("notes", "docs/plan.md", "plan.md", false).with(vec![plan])]),
            NavNode::agent("notes", engineer, "engineer", Some("s4".into())).with(vec![
                NavNode::shell("notes", engineer, "s4".into(), "build", "build"),
                NavNode::reminder("notes", "p1", "nightly check"),
            ]),
        ],
    }
}

#[test]
fn the_docs_example_is_what_the_builders_make() {
    assert_eq!(example_root().to_line(), ROOT_LINE);
    assert_eq!(example_microspace().to_line(), MICROSPACE_LINE);
}

#[test]
fn the_docs_example_reads_back() {
    let root: Outbound = serde_json::from_str(ROOT_LINE).unwrap();
    assert_eq!(root, example_root());
    let microspace: Outbound = serde_json::from_str(MICROSPACE_LINE).unwrap();
    assert_eq!(microspace, example_microspace());
}

#[test]
fn the_protocol_doc_holds_the_example() {
    let doc = include_str!("../../../../docs/protocol.md");
    assert!(doc.contains(ROOT_LINE), "protocol.md lacks the nav-root example");
    assert!(doc.contains(MICROSPACE_LINE), "protocol.md lacks the nav-microspace example");
    assert!(doc.contains(&format!("`{FEATURE}`")), "protocol.md doesn't name the feature");
}

#[test]
fn every_kind_round_trips() {
    let nodes = [
        NavNode::folder(".", "root"),
        NavNode::microspace(".", "root"),
        NavNode::directory("ms/docs", "docs"),
        NavNode::agent("ms", "a1", "a", Some("s1".into())),
        NavNode::agent("ms", "a1", "a", None),
        NavNode::file("ms", "x.md", "x.md", true),
        NavNode::shell("ms", "a1", "s1".into(), "!", "!"),
        NavNode::reminder("ms", "p2", "every hour"),
        NavNode::terminal("s7".into(), "zsh"),
        NavNode::directory("ms/.git", ".git").hide(),
    ];
    for node in nodes {
        let line = serde_json::to_string(&node).unwrap();
        let back: NavNode = serde_json::from_str(&line).unwrap();
        assert_eq!(back, node, "{line}");
    }
}

#[test]
fn agent_shell_and_reminder_keys_name_their_microspace() {
    let keys = |location: &str| {
        [
            NavNode::agent(location, "a1", "a", None).key,
            NavNode::shell(location, "a1", "s1".into(), "!", "!").key,
            NavNode::reminder(location, "p2", "every hour").key,
        ]
    };
    assert_eq!(keys("apps/macs"), ["agent:apps/macs|a1", "shell:apps/macs|a1/!", "reminder:apps/macs|p2"]);
    // the root microspace's key is `.`, however its location is written
    assert_eq!(keys(""), ["agent:.|a1", "shell:.|a1/!", "reminder:.|p2"]);
    assert_eq!(keys("."), keys(""));
    // the same agent id in two microspaces: two keys
    assert_ne!(keys("notes"), keys("apps/macs"));
}

#[test]
fn a_file_is_gone_only_when_it_says_so() {
    let gone = serde_json::to_value(NavNode::file("ms", "x.md", "x.md", true)).unwrap();
    assert_eq!(gone["gone"], true);
    assert_eq!(gone["key"], "file:ms/x.md");
    let there = serde_json::to_value(NavNode::file(".", "x.md", "x.md", false)).unwrap();
    assert!(there.get("gone").is_none());
    assert_eq!(there["key"], "file:x.md");
}

#[test]
fn a_star_never_goes_on_the_wire() {
    let node = NavNode::agent("ms", "a1", "zed", None).star(true);
    let line = serde_json::to_string(&node).unwrap();
    assert!(!line.contains("star"), "{line}");
    let back: NavNode = serde_json::from_str(&line).unwrap();
    assert!(!back.starred.0);
    // the same line, the same rows: the star alone changes nothing
    assert_eq!(back, node);
}

#[test]
fn a_kind_this_reader_does_not_know_reads_as_unknown() {
    let line = r#"{"key":"x:1","kind":"sparkle","label":"new","children":[{"key":"agent:ms|a1","kind":"agent","label":"a","id":"a1"}]}"#;
    let node: NavNode = serde_json::from_str(line).unwrap();
    assert_eq!(node.kind, NavKind::Unknown);
    assert_eq!(node.children, vec![NavNode::agent("ms", "a1", "a", None)]);
    // a whole broadcast with one still reads
    let line = format!(r#"{{"type":"nav-microspace","location":"ms","nodes":[{line}]}}"#);
    assert!(serde_json::from_str::<Outbound>(&line).is_ok(), "{line}");
}

const LEVEL_LINES: [&str; 4] = [
    r#"{"type":"nav-level","key":".","nodes":[{"key":"Desktop","kind":"folder","label":"Desktop","children":[]},{"key":"notes","kind":"microspace","label":"notes","children":[],"location":"notes"}]}"#,
    r#"{"type":"nav-level","key":"notes/docs","nodes":[{"key":"notes/docs/.drafts","kind":"directory","label":".drafts","children":[],"hidden":true},{"key":"file:notes/docs/plan.md","kind":"file","label":"plan.md","children":[{"key":"agent:notes|2026-12-02-140000+1100","kind":"agent","label":"plan.md","children":[],"id":"2026-12-02-140000+1100"}],"path":"docs/plan.md"},{"key":"terminal:s7","kind":"terminal","label":"Shell 7","children":[],"session":"s7"}],"more":3}"#,
    r#"{"type":"nav-level","key":"notes/old","nodes":[],"missing":true}"#,
    r#"{"type":"nav-level","key":"Desktop","nodes":[],"denied":"Operation not permitted"}"#,
];

const LEVEL_REQUESTS: [&str; 3] = [
    r#"{"type":"nav-open","req":"o1","keys":[".","notes/docs","notes/old","Desktop"]}"#,
    r#"{"type":"nav-hidden","show":true}"#,
    r#"{"type":"nav-close","keys":["notes/docs"]}"#,
];

fn example_levels() -> [Outbound; 4] {
    let plan = NavNode::file("notes", "docs/plan.md", "plan.md", false).with(vec![NavNode::agent(
        "notes",
        "2026-12-02-140000+1100",
        "plan.md",
        None,
    )]);
    [
        Outbound::NavLevel {
            key: ".".into(),
            nodes: vec![NavNode::folder("Desktop", "Desktop"), NavNode::microspace("notes", "notes")],
            missing: false,
            denied: None,
            more: 0,
        },
        Outbound::NavLevel {
            key: "notes/docs".into(),
            nodes: vec![
                NavNode::directory("notes/docs/.drafts", ".drafts").hide(),
                plan,
                NavNode::terminal("s7".into(), "Shell 7"),
            ],
            missing: false,
            denied: None,
            more: 3,
        },
        Outbound::NavLevel {
            key: "notes/old".into(),
            nodes: Vec::new(),
            missing: true,
            denied: None,
            more: 0,
        },
        Outbound::NavLevel {
            key: "Desktop".into(),
            nodes: Vec::new(),
            missing: false,
            denied: Some("Operation not permitted".into()),
            more: 0,
        },
    ]
}

/// protocol.md's link example: a link to a folder in another microspace
const LINK_LINE: &str = r#"{"key":"file:notes/latest","kind":"file","label":"latest","children":[],"path":"latest","link":{"to":"/home/user/dev/fx-agents/notes/docs","key":"notes/docs","folder":true}}"#;

#[test]
fn a_link_goes_only_on_a_file_that_is_one_and_reads_back() {
    let link = NavLink {
        to: Some("/home/user/dev/fx-agents/notes/docs".into()),
        key: Some("notes/docs".into()),
        folder: true,
        gone: false,
    };
    let node = NavNode::file("notes", "latest", "latest", false).linked(Some(link));
    assert_eq!(serde_json::to_string(&node).unwrap(), LINK_LINE);
    assert_eq!(serde_json::from_str::<NavNode>(LINK_LINE).unwrap(), node);
    assert!(include_str!("../../../../docs/protocol.md").contains(LINK_LINE), "protocol.md lacks the link example");
    // a plain file has none; a broken link and one outside say only what they know
    let plain = serde_json::to_value(NavNode::file("notes", "a.md", "a.md", false)).unwrap();
    assert!(plain.get("link").is_none());
    let broken = NavLink { to: Some("/m/notes/x".into()), gone: true, ..NavLink::default() };
    assert_eq!(serde_json::to_string(&broken).unwrap(), r#"{"to":"/m/notes/x","gone":true}"#);
    let bare = NavLink::default();
    assert_eq!(serde_json::to_string(&bare).unwrap(), "{}");
    assert_eq!(serde_json::from_str::<NavLink>("{}").unwrap(), bare);
}

#[test]
fn the_docs_levels_are_what_the_builders_make_and_read_back() {
    for (level, line) in example_levels().iter().zip(LEVEL_LINES) {
        assert_eq!(level.to_line(), line);
        assert_eq!(&serde_json::from_str::<Outbound>(line).unwrap(), level);
    }
}

#[test]
fn the_docs_level_requests_read_as_asked() {
    use crate::wire::{parse_request, Request};
    let asked: Vec<Request> = LEVEL_REQUESTS.iter().map(|line| parse_request(line).unwrap()).collect();
    assert_eq!(
        asked,
        [
            Request::NavOpen {
                req: Some("o1".into()),
                keys: vec![".".into(), "notes/docs".into(), "notes/old".into(), "Desktop".into()],
            },
            Request::NavHidden { req: None, show: true },
            Request::NavClose {
                req: None,
                keys: vec!["notes/docs".into()],
            },
        ]
    );
}

#[test]
fn the_protocol_doc_holds_the_levels() {
    let doc = include_str!("../../../../docs/protocol.md");
    for line in LEVEL_LINES.iter().chain(&LEVEL_REQUESTS) {
        assert!(doc.contains(line), "protocol.md lacks {line}");
    }
    assert!(doc.contains(&format!("`{FEATURE_LEVELS}`")), "protocol.md doesn't name the feature");
    assert!(doc.contains(&format!("At most {LEVEL_CAP} rows")), "protocol.md doesn't give the cap");
}

#[test]
fn a_terminal_is_keyed_by_its_session_and_hidden_only_when_marked() {
    let terminal = serde_json::to_value(NavNode::terminal("s7".into(), "zsh")).unwrap();
    assert_eq!(terminal["key"], "terminal:s7");
    assert_eq!(terminal["session"], "s7");
    assert!(terminal.get("hidden").is_none());
    let dot = serde_json::to_value(NavNode::file("ms", ".env", ".env", false).hide()).unwrap();
    assert_eq!(dot["hidden"], true);
}

#[test]
fn a_node_with_no_children_listed_reads_as_a_leaf() {
    let line = r#"{"key":"agent:ms|a1","kind":"agent","label":"a","id":"a1"}"#;
    let node: NavNode = serde_json::from_str(line).unwrap();
    assert_eq!(node, NavNode::agent("ms", "a1", "a", None));
}
