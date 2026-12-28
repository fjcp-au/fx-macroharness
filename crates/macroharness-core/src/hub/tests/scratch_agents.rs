//! Scratch agents never typed in, through the hub (`hub::scratch_agents`):
//! one whose session ends is archived by `auto` once MICA has exited, and
//! one typed in is kept; at the start, one quiet for a day is archived, and
//! a young one, a typed one and one from before `last-human` are kept; a
//! package agent is found and archived as the old store's is.

use std::path::Path;
use std::time::SystemTime;

use super::*;
use macroharness_spaces::conversations::directory;
use macroharness_spaces::scratch::NOTE_GRACE;

const STAMP: &str = "2026-11-30-100000+1100";

/// an agent of the scratch microspace `dir`, its `meta.json` with `more`
fn agent(dir: &Path, id: &str, more: Value) -> PathBuf {
    let convo = directory(dir).join(id);
    std::fs::create_dir_all(&convo).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2,
                          "last-active":"2026-11-30T10:00:00+11:00"});
    for (key, value) in more.as_object().unwrap() {
        meta[key] = value.clone();
    }
    std::fs::write(convo.join("meta.json"), meta.to_string()).unwrap();
    convo
}

/// a package agent `<base>.agent/` of the scratch microspace `dir`, never
/// typed in; its conversation folder
fn package(dir: &Path, base: &str, stamp: &str) -> PathBuf {
    let suffix = microprotocol_util::locations::package_suffix();
    let package = dir.join(format!("{base}{suffix}"));
    let conversation = package.join("conversation");
    std::fs::create_dir_all(&conversation).unwrap();
    let agent = microprotocol::packages::AgentJson::new(stamp);
    // written as microharness-convos writes it; its own writer takes its
    // pinned microprotocol's `AgentJson`, not this one
    let text = format!("{}\n", serde_json::to_string_pretty(&agent).unwrap());
    std::fs::write(microprotocol_util::locations::package_agent_json(&package), text).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"stamp":stamp,
                      "last-active":"2026-11-29T22:00:00+11:00"});
    std::fs::write(conversation.join("meta.json"), meta.to_string()).unwrap();
    conversation
}

/// its folder changed longer ago than the grace
fn aged(convo: &Path) {
    let then = SystemTime::now() - NOTE_GRACE - Duration::from_secs(5);
    std::fs::File::open(convo).unwrap().set_modified(then).unwrap();
}

/// the ids archived so far
fn archived(rig: &Rig) -> Vec<String> {
    rig.archiver.calls().into_iter().map(|(_, id, _)| id).collect()
}

/// a new scratch agent whose MICA announces `STAMP` (with `meta`), then
/// is stopped and exits
fn ended_scratch_agent(rig: &Rig, meta: Value) -> PathBuf {
    let client = rig.client();
    let (location, session, mica) = rig.scratch_new(&client, None);
    let dir = PathBuf::from(&location);
    agent(&dir, STAMP, meta);
    mica.says(json!({"type":"conversation-changed","id":"100000","stamp":STAMP}));
    client.settle();
    client.send(json!({"type":"stop","session":session}));
    client.settle();
    assert!(mica.closed());
    assert!(archived(rig).is_empty(), "not before MICA has exited");
    mica.events.exited(Some(0));
    client.settle();
    dir
}

#[test]
fn a_scratch_agent_never_typed_in_is_archived_by_auto_once_its_mica_exits() {
    let rig = Rig::new();
    let dir = ended_scratch_agent(&rig, json!({}));
    wait_for("the archive", || !archived(&rig).is_empty());
    let (microspace, id, by) = rig.archiver.calls()[0].clone();
    assert_eq!((microspace, id.as_str(), by.as_str()), (dir, STAMP, "auto"));
    let logged = || {
        rig.log
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("scratch archive:") && line.contains("never typed in"))
    };
    wait_for("the log line", logged);
}

#[test]
fn a_scratch_agent_typed_in_is_kept_when_its_session_ends() {
    let rig = Rig::new();
    ended_scratch_agent(&rig, json!({"last-human":"2026-11-30T10:01:00+11:00"}));
    thread::sleep(Duration::from_millis(200));
    assert!(archived(&rig).is_empty(), "{:?}", archived(&rig));
}

#[test]
fn the_start_archives_a_scratch_agent_quiet_for_a_day_and_keeps_the_rest() {
    let rig = Rig::with(|settings| {
        let dir = microprotocol::scratch::ensure_microspace(&settings.scratch).unwrap();
        aged(&agent(&dir, "2026-11-29-204451+1100", json!({})));
        aged(&agent(&dir, "2026-11-29-210000+1100", json!({"last-human":"2026-11-29T21:01:00+11:00"})));
        aged(&agent(&dir, "2026-11-20-100000+1100", json!({})));
        // made just now: another harness's, about to be typed in
        agent(&dir, "2026-11-30-090000+1100", json!({}));
        // a package, as MICA makes them now
        let conversation = package(&dir, "untyped", "2026-11-29-220000+1100");
        aged(&conversation);
        aged(conversation.parent().unwrap());
    });
    wait_for("both archives", || archived(&rig).len() >= 2);
    thread::sleep(Duration::from_millis(200));
    let mut ids = archived(&rig);
    ids.sort();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_eq!(ids[0], "2026-11-29-204451+1100");
    assert!(ids[1].starts_with("untyped"), "{ids:?}");
}
