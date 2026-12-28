//! Attached agents' packages following their files (`hub::following`;
//! item 011807): the file's record kept current in `meta.json`, the package
//! renamed beside a moved file, a lost one found again later, and a running
//! agent moved only between turns

use super::files::{file_package, files_rig, A};
use super::*;
use macroharness_spaces::files;
use microprotocol::segment;
use microprotocol_util::clock::LocalTime;
use std::time::SystemTime;

/// the package's `meta.json`
fn meta(package: &Path) -> Value {
    let text = std::fs::read_to_string(package.join("conversation/meta.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// the package's `agent.json`'s `about`
fn about(package: &Path) -> Value {
    let text = std::fs::read_to_string(package.join("agent.json")).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["about"].clone()
}

/// a rig following `ms` (a client has had the microspaces), with an
/// attached package on `docs/a.md` whose record is written
fn attached_rig() -> (Rig, Watcher, PathBuf) {
    let rig = files_rig(Duration::from_millis(20), Duration::from_millis(50));
    let package = file_package(rig.root.path(), "docs/a.md.agent-test", A);
    let client = rig.client();
    client.send(json!({"type":"microspaces"}));
    assert!(matches!(client.next(), Outbound::Microspaces { .. }));
    // the package came after the start's scan: a rescan finds it
    client.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert!(matches!(client.next(), Outbound::Rescanned { .. }));
    assert!(matches!(client.next(), Outbound::Conversations { .. }));
    wait_for("the file's record", || {
        let meta = meta(&package);
        meta["file_id"].is_object() && meta["file_hash"]["size"] == 4
    });
    (rig, client, package)
}

/// the package's `agent.json` names `file`: it has moved there, and is
/// done moving (the rename comes before the name is written)
fn moved_to(package: &Path, file: &str) -> bool {
    package.join("agent.json").is_file() && about(package) == file
}

/// the notices in the package's transcript
fn notices(package: &Path) -> Vec<String> {
    segment::load(&package.join("conversation"))
        .map(|loaded| {
            loaded
                .entries
                .iter()
                .filter(|entry| entry.kind() == "notice")
                .map(|entry| entry.str_field("text").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn an_attached_files_record_is_kept_current_in_its_meta() {
    let (rig, _client, package) = attached_rig();
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A, longer now\n").unwrap();
    wait_for("the new hash", || meta(&package)["file_hash"]["size"] == 16);
}

#[test]
fn a_moved_file_takes_its_package_and_its_view_with_it() {
    let (rig, client, package) = attached_rig();
    let root = rig.root.path().to_owned();
    // it has a transcript, for the note
    segment::Writer::create(&package.join("conversation"), &LocalTime::at(SystemTime::now())).unwrap();
    let (_session, view) = rig.edit(&client, "docs/a.md");
    std::fs::rename(root.join("ms/docs/a.md"), root.join("ms/docs/moved.md")).unwrap();
    let moved = root.join("ms/docs/moved.md.agent-test");
    wait_for("the package", || moved_to(&moved, "moved.md"));
    assert!(!package.exists(), "renamed, not copied");
    assert_eq!(meta(&moved)["file_hash"]["size"], 4);
    wait_for("the retarget", || !super::viewer::sent_up(&view).is_empty());
    assert_eq!(super::viewer::sent_up(&view)[0]["path"], "docs/moved.md");
    wait_for("the note", || !notices(&moved).is_empty());
    assert_eq!(notices(&moved), ["The file moved: docs/a.md to docs/moved.md"]);
}

#[test]
fn a_lost_package_is_found_again_when_its_file_comes_back_elsewhere() {
    let (rig, _client, package) = attached_rig();
    let root = rig.root.path().to_owned();
    // out of the microspace: lost, and nothing written
    std::fs::rename(root.join("ms/docs/a.md"), root.join("outside.md")).unwrap();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(about(&package), "a.md", "still named for its file");
    // back, under another name, long after the search by content
    std::fs::rename(root.join("outside.md"), root.join("ms/docs/back.md")).unwrap();
    let back = root.join("ms/docs/back.md.agent-test");
    wait_for("the package", || moved_to(&back, "back.md"));
}

#[test]
fn a_held_package_waits_for_its_agents_turn_to_end_then_moves_and_resumes() {
    let (rig, client, package) = attached_rig();
    let root = rig.root.path().to_owned();
    // its agent runs here, as MICA would: holding the package
    let lock = hold(&package.join("conversation"));
    let (_session, mica) = rig.start(&client);
    mica.says(json!({"type":"conversation-changed","id":"docs/a.md.agent-test","stamp":A}));
    client.event();
    mica.says(json!({"type":"title","activity":"working"}));
    client.event();
    std::fs::rename(root.join("ms/docs/a.md"), root.join("ms/docs/b.md")).unwrap();
    thread::sleep(Duration::from_millis(300));
    assert!(!mica.closed(), "mid-turn, it is left to work");
    assert!(package.is_dir(), "and its package where it was");
    // a rescan meanwhile: an attached package is still its agent's own,
    // so it is not taken for gone
    client.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert!(matches!(client.next(), Outbound::Rescanned { .. }));
    assert!(matches!(client.next(), Outbound::Conversations { .. }));
    // its turn ends: it comes down, its package follows, and it resumes
    mica.says(prompt());
    wait_for("the agent down", || mica.closed());
    drop(lock);
    mica.events.exited(Some(0));
    wait_for("the agent again", || rig.spawned() == 2);
    let moved = root.join("ms/docs/b.md.agent-test");
    assert_eq!(about(&moved), "b.md");
    assert!(!package.exists());
    assert_eq!(rig.fake(1).launch.args, ["--cwd", "docs", A]);
}

#[test]
fn a_file_moved_back_before_the_turn_ends_leaves_its_agent_where_it_was() {
    let (rig, client, package) = attached_rig();
    let root = rig.root.path().to_owned();
    let lock = hold(&package.join("conversation"));
    let (_session, mica) = rig.start(&client);
    mica.says(json!({"type":"conversation-changed","id":"docs/a.md.agent-test","stamp":A}));
    client.event();
    mica.says(json!({"type":"title","activity":"working"}));
    client.event();
    let file_id = meta(&package)["file_id"].clone();
    // moved, and the rename waits for the turn's end
    std::fs::rename(root.join("ms/docs/a.md"), root.join("ms/docs/b.md")).unwrap();
    thread::sleep(Duration::from_millis(300));
    // moved back (an undo, a revert) before the turn ends
    std::fs::rename(root.join("ms/docs/b.md"), root.join("ms/docs/a.md")).unwrap();
    thread::sleep(Duration::from_millis(300));
    mica.says(prompt());
    thread::sleep(Duration::from_millis(300));
    assert!(!mica.closed(), "nothing to move: it is not taken down");
    assert_eq!(rig.spawned(), 1);
    assert_eq!(about(&package), "a.md");
    assert!(!root.join("ms/docs/b.md.agent-test").exists());
    assert_eq!(meta(&package)["file_id"], file_id);
    drop(lock);
}

#[test]
fn a_package_held_elsewhere_waits_until_it_is_free() {
    let (rig, _client, package) = attached_rig();
    let root = rig.root.path().to_owned();
    let lock = hold(&package.join("conversation"));
    std::fs::rename(root.join("ms/docs/a.md"), root.join("ms/docs/c.md")).unwrap();
    thread::sleep(Duration::from_millis(300));
    assert!(package.is_dir(), "another harness's agent has it");
    drop(lock);
    let moved = root.join("ms/docs/c.md.agent-test");
    wait_for("the package", || moved_to(&moved, "c.md"));
    assert!(files::named(&super::files::convos(&root), A).is_some());
}
