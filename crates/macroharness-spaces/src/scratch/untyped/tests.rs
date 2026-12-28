use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use microharness_convos::{Acquired, Lock};
use microprotocol_util::clock::LocalTime;
use serde_json::{json, Value};

use super::*;
use crate::conversations::{directory, list_in};
use crate::scratch::tests::package;

const OLD: &str = "2026-11-25T10:00:00+11:00";

fn agent(microspace: &Path, id: &str, meta: Value) -> PathBuf {
    let dir = directory(microspace).join(id);
    fs::create_dir_all(&dir).unwrap();
    let mut all = json!({"format":"mica-conversation-meta","version":2, "last-active": OLD});
    all.as_object_mut()
        .unwrap()
        .extend(meta.as_object().unwrap().clone());
    fs::write(dir.join("meta.json"), all.to_string()).unwrap();
    dir
}

fn ids(entries: Vec<Entry>) -> Vec<String> {
    let mut ids: Vec<String> = entries.into_iter().map(|entry| entry.id).collect();
    ids.sort();
    ids
}

#[test]
fn only_an_agent_no_human_typed_in_is_never_typed() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    agent(ms, "2026-11-29-204451+1100", json!({}));
    agent(ms, "2026-11-29-210000+1100", json!({"last-human": OLD}));
    agent(ms, "2026-11-29-220000+1100-kept", json!({"name": "Kept"}));
    agent(ms, "2026-11-29-230000+1100", json!({"starred": true}));
    agent(ms, "2026-11-29-233000+1100", json!({"archived": {"at": OLD, "by": "auto"}}));
    // before MICA kept `last-human`: it may have been typed in
    agent(ms, "2026-11-23-100000+1100", json!({}));
    let picked = list_in(&directory(ms))
        .into_iter()
        .filter(never_typed)
        .collect();
    assert_eq!(ids(picked), ["2026-11-29-204451+1100"]);
}

#[test]
fn of_the_packages_a_file_agent_and_a_copy_are_kept() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    package(ms, "plain", "2026-11-29-204451+1100", None, None);
    package(ms, "typed", "2026-11-29-210000+1100", Some("Typed"), None);
    package(ms, "note", "2026-11-29-220000+1100", None, Some("notes/a.md"));
    // the same stamp twice: both are copies (neither is the original), so both are kept
    package(ms, "first", "2026-11-29-230000+1100", None, None);
    package(ms, "second", "2026-11-29-230000+1100", None, None);
    let all = list_in(&directory(ms));
    assert_eq!(all.iter().filter(|entry| entry.copy).count(), 2, "{all:?}");
    let mut stamps: Vec<String> = all
        .into_iter()
        .filter(never_typed)
        .map(|entry| {
            assert!(entry.package.is_some() && !entry.copy, "{entry:?}");
            entry.stamp
        })
        .collect();
    stamps.sort();
    assert_eq!(stamps, ["2026-11-29-204451+1100"]);
}

#[test]
fn the_start_takes_only_a_quiet_one_no_lock_holds() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    agent(ms, "2026-11-29-204451+1100", json!({}));
    let held = agent(ms, "2026-11-29-210000+1100", json!({}));
    let _lock = match Lock::acquire(&held).unwrap() {
        Acquired::Held(lock) => lock,
        Acquired::Busy => panic!("busy"),
    };
    let later = SystemTime::now() + NOTE_GRACE + Duration::from_secs(60);
    assert_eq!(
        ids(stale(list_in(&directory(ms)), later)),
        ["2026-11-29-204451+1100"]
    );
    // its folder changed within the grace: kept for now
    assert!(stale(list_in(&directory(ms)), SystemTime::now()).is_empty());
    // active within the grace: kept for now, however old its folder
    let busy = tempfile::tempdir().unwrap();
    let recent = LocalTime::now().iso_seconds();
    let dir = agent(busy.path(), "2026-11-30-100000+1100", json!({"last-active": recent}));
    let long_ago = SystemTime::now() - NOTE_GRACE * 3;
    fs::File::open(&dir).unwrap().set_modified(long_ago).unwrap();
    assert!(stale(list_in(&directory(busy.path())), SystemTime::now()).is_empty());
    // the same, quiet on both counts: taken
    let quiet = tempfile::tempdir().unwrap();
    let dir = agent(quiet.path(), "2026-11-30-100000+1100", json!({}));
    fs::File::open(&dir).unwrap().set_modified(long_ago).unwrap();
    assert_eq!(stale(list_in(&directory(quiet.path())), SystemTime::now()).len(), 1);
    // a package: kept while its folder is young, taken once it is quiet too
    let packaged = tempfile::tempdir().unwrap();
    let stamp = "2026-11-30-100000+1100";
    let conversation = package(packaged.path(), "plain", stamp, None, None);
    let meta = json!({"format":"mica-conversation-meta","version":2,"stamp":stamp,"last-active":OLD});
    fs::write(conversation.join("meta.json"), meta.to_string()).unwrap();
    assert!(stale(list_in(&directory(packaged.path())), SystemTime::now()).is_empty());
    for dir in [conversation.as_path(), conversation.parent().unwrap()] {
        fs::File::open(dir).unwrap().set_modified(long_ago).unwrap();
    }
    assert_eq!(stale(list_in(&directory(packaged.path())), SystemTime::now()).len(), 1);
}
