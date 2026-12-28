use std::fs;
use std::path::PathBuf;

use microharness_convos::{Acquired, Lock};
use serde_json::{json, Value};

use super::*;
use crate::conversations::{directory, list_in};

/// 2026-12-02T10:00:00+11:00 as epoch seconds
const ENDED: i64 = 1_796_166_000;
const ENDED_AT: &str = "2026-12-02T10:00:00+11:00";

fn agent(microspace: &Path, id: &str, meta: Value) -> PathBuf {
    let dir = directory(microspace).join(id);
    fs::create_dir_all(&dir).unwrap();
    let mut all = json!({"format":"mica-conversation-meta","version":2});
    all.as_object_mut()
        .unwrap()
        .extend(meta.as_object().unwrap().clone());
    fs::write(dir.join("meta.json"), all.to_string()).unwrap();
    dir
}

fn ended() -> Value {
    json!({"ended": {"at": ENDED_AT, "reason": "end-agent"}})
}

#[test]
fn the_ended_mark_is_read_and_an_archived_mark_overrules_it() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    assert_eq!(store::iso_epoch(ENDED_AT), Some(ENDED));
    let done = agent(ms, "2026-11-01-100000+1100-done", ended());
    assert_eq!(ended_at(&done), Some(ENDED));
    let mut back = ended();
    back["archived"] = json!({"at": ENDED_AT, "by": "auto"});
    let back = agent(ms, "2026-11-01-110000+1100-back", back);
    assert_eq!(ended_at(&back), None);
    let live = agent(ms, "2026-11-01-120000+1100-live", json!({}));
    assert_eq!(ended_at(&live), None);
    let odd = agent(ms, "2026-11-01-130000+1100-odd", json!({"ended": {"at": "soon"}}));
    assert_eq!(ended_at(&odd), None);
    // an `archived` mark that doesn't parse still holds it back
    let mut doubt = ended();
    doubt["archived"] = json!("yes");
    let doubt = agent(ms, "2026-11-01-140000+1100-doubt", doubt);
    assert_eq!(ended_at(&doubt), None);
}

#[test]
fn an_ended_agent_is_due_after_the_wait_unless_held_or_starred() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    agent(ms, "2026-11-01-100000+1100-done", ended());
    let mut starred = ended();
    starred["starred"] = json!(true);
    agent(ms, "2026-11-01-110000+1100-starred", starred);
    let held = agent(ms, "2026-11-01-120000+1100-held", ended());
    agent(ms, "2026-11-01-130000+1100-live", json!({}));
    let lock = match Lock::acquire(&held).unwrap() {
        Acquired::Held(lock) => lock,
        Acquired::Busy => panic!("busy"),
    };
    let ids = |now: i64| -> Vec<String> {
        due(list_in(&directory(ms)), now, AFTER)
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    };
    assert!(ids(ENDED + 3599).is_empty(), "not yet");
    assert_eq!(ids(ENDED + 3600), ["2026-11-01-100000+1100-done"]);
    lock.release();
}
