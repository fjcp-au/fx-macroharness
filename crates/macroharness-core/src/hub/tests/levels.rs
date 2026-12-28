//! The tree's levels (`hub::levels`): each client's open rows, a level sent
//! on open, again on a change, never after a close; hidden files on request;
//! a client back after a drop; a key that is missing or denied; a root that
//! is a microspace, its own row holding its agents and terminals apart from
//! `.`, and a folder that is also one of its directories showing both; and the
//! git-ignored paths, once git has answered; a change on disk alone, through
//! the watcher (`hub::watch`), and one the test sends it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use macroharness_wire::nav::{NavKind, NavNode, ROOT_MICROSPACE_KEY};
use microprotocol::file_session::About;

use super::*;

/// one `nav-level`, as the tests read it
#[derive(Debug)]
struct Got {
    key: String,
    nodes: Vec<NavNode>,
    missing: bool,
    denied: Option<String>,
}

impl Got {
    fn keys(&self) -> Vec<&str> {
        self.nodes.iter().map(|node| node.key.as_str()).collect()
    }

    fn node(&self, key: &str) -> Option<&NavNode> {
        self.nodes.iter().find(|node| node.key == key)
    }
}

/// a rig whose root is a git repository of its own (so the repository
/// around the test's folder is never read), ignoring `target/`, with
/// `ms/src`, `ms/target`, `ms/a.txt` and `ms/.hidden`
fn rig() -> Rig {
    rig_with(|_| {})
}

/// `rig`, with no FSEvents stream: the test sends the watcher's changes
fn unwatched() -> Rig {
    rig_with(|settings| settings.nav_watch = false)
}

/// `rig`, its settings tweaked
fn rig_with(tweak: impl FnOnce(&mut Settings)) -> Rig {
    let root = tempfile::tempdir().unwrap();
    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root.path())
        .status()
        .unwrap()
        .success();
    assert!(ok, "git init");
    fs::write(root.path().join(".gitignore"), "target/\n").unwrap();
    for folder in ["ms/src", "ms/target"] {
        fs::create_dir_all(root.path().join(folder)).unwrap();
    }
    for file in ["ms/a.txt", "ms/.hidden"] {
        fs::write(root.path().join(file), "").unwrap();
    }
    Rig::over(root, tweak)
}

/// the next `nav-level`, past anything else
fn level(watcher: &Watcher) -> Got {
    loop {
        if let Outbound::NavLevel {
            key,
            nodes,
            missing,
            denied,
            ..
        } = watcher.0.recv_timeout(WAIT).expect("a level within the wait")
        {
            return Got {
                key,
                nodes,
                missing,
                denied,
            };
        }
    }
}

/// the `nav-level`s sent before a ping's pong, once the throttle has passed
fn levels(watcher: &Watcher) -> Vec<Got> {
    thread::sleep(NAV_THROTTLE * 2);
    watcher.send(json!({"type":"ping","req":"levels"}));
    let mut found = Vec::new();
    loop {
        match watcher.0.recv_timeout(WAIT).expect("a line within the wait") {
            Outbound::Pong { .. } => return found,
            Outbound::NavLevel {
                key,
                nodes,
                missing,
                denied,
                ..
            } => found.push(Got {
                key,
                nodes,
                missing,
                denied,
            }),
            _ => {}
        }
    }
}

/// `microspaces` asked for and answered (a listing that differs from the
/// last marks the tree changed)
fn listed(watcher: &Watcher) {
    watcher.send(json!({"type":"microspaces"}));
    while !matches!(
        watcher.0.recv_timeout(WAIT).expect("a line within the wait"),
        Outbound::Microspaces { .. }
    ) {}
}

/// `ms`'s level once git has answered: `ms/target` hidden from then on
fn ms_once_git_answered(watcher: &Watcher) -> Got {
    loop {
        let got = level(watcher);
        if got.key == "ms" && got.node("ms/target").is_none_or(|node| node.hidden) {
            return got;
        }
    }
}

#[test]
fn an_open_gets_each_keys_level_in_order_and_a_close_stops_its_changes() {
    let rig = rig();
    let client = rig.client();
    client.send(json!({"type":"nav-open","req":"o1","keys":[".","ms","ms/src"]}));
    let root = level(&client);
    assert_eq!(root.key, ".");
    assert!(!root.missing);
    let ms = root.node("ms").expect("ms in the root");
    assert_eq!(ms.kind, NavKind::Microspace);
    assert!(root.node("file:file").is_some(), "the root's file: {:?}", root.keys());
    assert!(root.node(".git").is_none(), "a dot name left out");
    let ms = level(&client);
    assert_eq!(ms.key, "ms");
    assert!(ms.node("ms/src").is_some_and(|node| node.kind == NavKind::Directory));
    assert!(ms.node("file:ms/a.txt").is_some(), "{:?}", ms.keys());
    assert!(ms.node("ms/.hidden").is_none() && ms.node("file:ms/.hidden").is_none());
    assert_eq!(level(&client).key, "ms/src");
    ms_once_git_answered(&client);
    // closed, `.` changes unsent; a new microspace changes the root
    client.send(json!({"type":"nav-close","keys":["."]}));
    listed(&client);
    fs::create_dir_all(rig.root.path().join("new/.microspace")).unwrap();
    listed(&client);
    let sent = levels(&client);
    assert!(sent.is_empty(), "nothing for a closed or unchanged level: {sent:?}");
    // open again, it comes whole
    client.send(json!({"type":"nav-open","keys":["."]}));
    let root = level(&client);
    assert!(root.node("new").is_some_and(|node| node.kind == NavKind::Microspace));
}

#[test]
fn a_link_in_a_level_says_where_it_leads_by_its_original_s_key() {
    let rig = unwatched();
    let root = rig.root.path();
    fs::create_dir_all(root.join("other/.microspace")).unwrap();
    fs::write(root.join("other/notes.md"), "").unwrap();
    std::os::unix::fs::symlink("../other/notes.md", root.join("ms/latest")).unwrap();
    std::os::unix::fs::symlink("../other", root.join("ms/elsewhere")).unwrap();
    std::os::unix::fs::symlink("/nowhere/at/all", root.join("ms/out")).unwrap();
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":["ms"]}));
    let ms = level(&client);
    assert_eq!(ms.key, "ms");
    let link = |key: &str| {
        let node = ms.node(key).unwrap_or_else(|| panic!("{key} in {:?}", ms.keys()));
        assert_eq!(node.kind, NavKind::File, "a link is a file row");
        node.link.clone().unwrap_or_else(|| panic!("{key} has a link"))
    };
    let latest = link("file:ms/latest");
    assert_eq!((latest.key.as_deref(), latest.folder, latest.gone), (Some("file:other/notes.md"), false, false));
    assert!(latest.to.is_some_and(|to| to.ends_with("/other/notes.md")));
    let elsewhere = link("file:ms/elsewhere");
    assert_eq!((elsewhere.key.as_deref(), elsewhere.folder), (Some("other"), true));
    let out = link("file:ms/out");
    assert_eq!((out.key, out.to.as_deref(), out.gone), (None, Some("/nowhere/at/all"), false));
    assert_eq!(ms.node("file:ms/a.txt").and_then(|node| node.link.clone()), None);
}

#[test]
fn a_change_sends_only_the_levels_that_differ() {
    let rig = rig();
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":[".","ms"]}));
    assert_eq!(level(&client).key, ".");
    ms_once_git_answered(&client);
    assert!(levels(&client).is_empty(), "nothing more");
    listed(&client);
    fs::create_dir_all(rig.root.path().join("new/.microspace")).unwrap();
    listed(&client);
    // the watcher may send the root with `new` a folder before the look at
    // the tree makes it a microspace
    let sent = levels(&client);
    assert!(sent.iter().all(|got| got.key == "."), "the root alone changed: {sent:?}");
    let new = sent.last().and_then(|got| got.node("new"));
    assert!(new.is_some_and(|node| node.kind == NavKind::Microspace), "{sent:?}");
}

#[test]
fn a_git_ignored_folder_shows_until_git_answers_then_hides_unless_asked() {
    let rig = rig();
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":["ms"]}));
    let ms = ms_once_git_answered(&client);
    assert!(ms.node("ms/target").is_none(), "ignored, left out: {:?}", ms.keys());
    client.send(json!({"type":"nav-hidden","show":true}));
    let ms = level(&client);
    assert_eq!(ms.key, "ms");
    assert!(ms.node("ms/target").is_some_and(|node| node.hidden));
    assert!(ms.node("file:ms/.hidden").is_some_and(|node| node.hidden));
    assert!(ms.node("ms/src").is_some_and(|node| !node.hidden));
    // the same choice again changes nothing
    client.send(json!({"type":"nav-hidden","show":true}));
    assert!(levels(&client).is_empty());
}

#[test]
fn a_client_back_after_a_drop_gets_its_open_levels_again() {
    let rig = rig();
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":["."]}));
    assert_eq!(level(&client).key, ".");
    client.0.input.lose();
    client.0.input.resume();
    assert_eq!(level(&client).key, ".");
}

#[test]
fn a_key_with_no_folder_or_out_of_shape_is_missing_and_an_unreadable_one_denied() {
    let rig = rig();
    let locked = rig.root.path().join("ms/locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let client = rig.client();
    // and a root microspace's row, with the root no microspace
    let keys = ["nowhere", "../up", "ms/a.txt", ROOT_MICROSPACE_KEY, "ms/locked"];
    client.send(json!({"type":"nav-open","keys":keys}));
    let got: Vec<Got> = (0..5).map(|_| level(&client)).collect();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    for missing in &got[..4] {
        assert!(missing.missing && missing.nodes.is_empty(), "{missing:?}");
    }
    assert_eq!(got[4].key, "ms/locked");
    assert!(!got[4].missing);
    assert_eq!(got[4].denied.as_deref(), Some("Permission denied"));
}

/// an agent of the root's own microspace
const ROOT_AGENT: &str = "2026-12-05-020000+0800-home";

#[test]
fn a_root_that_is_a_microspace_has_a_row_of_its_own_holding_its_agents() {
    let rig = rig();
    let convos = rig.root.path().join(".microspace/convos");
    super::files::conversation_in(&convos, ROOT_AGENT, &About::Folder);
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":[".", ROOT_MICROSPACE_KEY]}));
    let top = level(&client);
    assert_eq!(top.key, ".");
    let row = top.node(ROOT_MICROSPACE_KEY).expect("the root's own row");
    assert_eq!(row.kind, NavKind::Microspace);
    assert_eq!(row.location.as_deref(), Some("."));
    let name = rig.root.path().file_name().unwrap().to_string_lossy();
    assert_eq!(row.label, name);
    assert!(top.node("ms").is_some(), "the other microspaces stay: {:?}", top.keys());
    let own = level(&client);
    assert_eq!(own.key, ROOT_MICROSPACE_KEY);
    let agent = format!("agent:.|{ROOT_AGENT}");
    assert_eq!(own.keys(), [agent.as_str()], "its rows alone, no disk entries");
    // the root's level and its microspace's row are never one level
    assert_ne!(top.keys(), own.keys());
    assert!(top.node(&agent).is_none());
}

#[test]
fn a_terminal_in_a_root_microspace_sits_in_its_rows_and_its_directory_opens_as_one() {
    let rig = rig_with(|settings| {
        settings.nav_follow = true;
        settings.summary_interval = std::time::Duration::ZERO;
    });
    for folder in [".microspace/convos", "docs"] {
        fs::create_dir_all(rig.root.path().join(folder)).unwrap();
    }
    let client = rig.client();
    let (session, shell) = start_terminal(&rig, &client, Value::Null);
    let docs = rig.root.path().join("docs");
    let osc = format!("\x1b]7;file://localhost{}\x07$ ", docs.display());
    shell.says(json!({"type":"output","data":b64(osc.as_bytes())}));
    levels(&client);
    client.send(json!({"type":"nav-open","keys":[ROOT_MICROSPACE_KEY, "docs"]}));
    let own = level(&client);
    assert_eq!(own.key, ROOT_MICROSPACE_KEY);
    let row = own.node("docs").expect("the directory holding the terminal");
    assert_eq!(row.kind, NavKind::Directory, "{:?}", own.keys());
    let opened = level(&client);
    assert_eq!(opened.key, "docs");
    let terminal = format!("terminal:{session}");
    assert!(opened.node(&terminal).is_some(), "{:?}", opened.keys());
}

#[test]
fn a_folder_that_is_also_a_root_microspace_directory_shows_both_rows() {
    let rig = rig();
    let root = rig.root.path();
    for folder in [".microspace/convos", "apps/x/.microspace"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let package = root.join("apps/home.agent-test");
    fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":"2026-12-05-020000+0800"});
    fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2});
    fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
    let client = rig.client();
    listed(&client);
    levels(&client);
    client.send(json!({"type":"nav-open","keys":["apps"]}));
    let apps = level(&client);
    assert_eq!(apps.key, "apps");
    assert!(apps.node("apps/x").is_some(), "the microspace: {:?}", apps.keys());
    let agents = apps.nodes.iter().filter(|node| node.kind == NavKind::Agent).count();
    assert_eq!(agents, 1, "the root microspace's agent: {:?}", apps.keys());
}

/// 013530: a package's row carries its folder name from the first level
/// that lists it, though its `agent.json` holds no name (as MICA writes a
/// new one)
#[test]
fn a_package_is_labelled_with_its_folder_name_from_its_first_row() {
    let rig = unwatched();
    let root = rig.root.path();
    for folder in [".microspace/convos", "apps"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let package = root.join("apps/engineer.agent-test");
    fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":"2026-12-05-164512+0800"});
    fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2});
    fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
    let client = rig.client();
    listed(&client);
    levels(&client);
    client.send(json!({"type":"nav-open","keys":["apps"]}));
    let apps = level(&client);
    let agents: Vec<&str> = apps
        .nodes
        .iter()
        .filter(|node| node.kind == NavKind::Agent)
        .map(|node| node.label.as_str())
        .collect();
    assert_eq!(agents, ["engineer"]);
}

#[test]
fn outside_a_file_made_in_an_open_folder_is_sent_with_no_look_at_the_tree() {
    let rig = rig();
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":["ms"]}));
    ms_once_git_answered(&client);
    fs::write(rig.root.path().join("ms/b.txt"), "").unwrap();
    while level(&client).node("file:ms/b.txt").is_none() {}
}

#[test]
fn a_change_sent_builds_the_levels_again_and_a_gitignore_or_a_lost_track_asks_git() {
    let rig = unwatched();
    let client = rig.client();
    client.send(json!({"type":"nav-open","keys":["ms"]}));
    ms_once_git_answered(&client);
    let disk = |paths: Vec<PathBuf>, rescan: bool| {
        rig.handle.tx.send(HubMsg::Disk { paths, rescan }).unwrap();
    };
    // a file made: nothing until the change comes, then the level again
    let made = rig.root.path().join("ms/b.txt");
    fs::write(&made, "").unwrap();
    assert!(levels(&client).is_empty(), "no stream, no change sent");
    disk(vec![made], false);
    let ms = level(&client);
    assert!(ms.node("file:ms/b.txt").is_some(), "{:?}", ms.keys());
    // a `.gitignore` changed: git asked again, `a.txt` ignored
    let gitignore = rig.root.path().join("ms/.gitignore");
    fs::write(&gitignore, "a.txt\n").unwrap();
    disk(vec![gitignore.clone()], false);
    while level(&client).node("file:ms/a.txt").is_some() {}
    // a lost track: every repository asked again, `a.txt` back
    fs::write(&gitignore, "").unwrap();
    disk(Vec::new(), true);
    while level(&client).node("file:ms/a.txt").is_none() {}
}
