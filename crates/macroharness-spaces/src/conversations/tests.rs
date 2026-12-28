use std::fs;
use std::time::Duration;

use microharness_convos::{Acquired, Lock};
use microprotocol::file_session::About;

use super::*;

fn conversation(microspace: &Path, id: &str, last_active: Option<&str>) -> PathBuf {
    let dir = directory(microspace).join(id);
    fs::create_dir_all(&dir).unwrap();
    if let Some(at) = last_active {
        fs::write(
            dir.join("meta.json"),
            serde_json::json!({"format":"mica-conversation-meta","version":2,"last-active":at})
                .to_string(),
        )
        .unwrap();
    }
    dir
}

/// the conversation held, as a MICA holds it: its lock, until dropped
fn hold(dir: &Path) -> Lock {
    match Lock::acquire(dir).unwrap() {
        Acquired::Held(lock) => lock,
        Acquired::Busy => panic!("busy"),
    }
}

#[test]
fn a_plain_folders_conversations_are_in_its_anonymous_state_dir() {
    // fx-microprotocol's slug, pinned to the values this harness checked
    // apart from it (the exotic path's hash computed in Python)
    assert_eq!(
        microprotocol_util::locations::anonymous_slug("/home/user/My Notes"),
        "home-user-My_Notes-8a58447bed0bafa5"
    );
    assert_eq!(
        microprotocol_util::locations::anonymous_slug("/home/user/Ünïcode & spaces/日本 (copy)"),
        "home-user-_n_code___spaces-____copy_-3814c4b7f7541050"
    );
    // with MICA's own state dir, the same directory MICA uses
    let folder = "/home/user/notes";
    assert_eq!(
        anonymous_directory(&microprotocol_util::locations::state_dir(), folder),
        microprotocol_util::locations::anonymous_state_dir(folder).join("convos")
    );
    assert_eq!(
        anonymous_directory(Path::new("/s"), folder),
        Path::new("/s/anonymous")
            .join(microprotocol_util::locations::anonymous_slug(folder))
            .join("convos")
    );
}

#[test]
fn names_match_on_their_stamps() {
    assert_eq!(
        stamp("2026-11-07-213458+1100-dev-claude"),
        "2026-11-07-213458+1100"
    );
    assert_eq!(stamp("notes"), "notes");
    assert!(same(
        "2026-11-07-213458+1100-dev-claude",
        "2026-11-07-213458+1100"
    ));
    assert!(!same("2026-11-07-213458+1100", "2026-11-07-213459+1100"));
    assert_eq!(
        name("2026-11-07-213458+1100", "213458"),
        "2026-11-07-213458+1100"
    );
    assert_eq!(
        name("2026-11-07-213458+1100", "2026-11-07-213458+1100"),
        "2026-11-07-213458+1100"
    );
    assert_eq!(
        name("2026-11-07-213458+1100", "dev-claude"),
        "2026-11-07-213458+1100-dev-claude"
    );
}

#[test]
fn the_list_is_newest_first_without_the_archive() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    conversation(
        ms,
        "2026-11-01-100000+1100-old",
        Some("2026-11-02T10:00:00+11:00"),
    );
    conversation(
        ms,
        "2026-10-01-100000+1100-busy",
        Some("2026-11-05T10:00:00+11:00"),
    );
    // no meta: its stamp says when
    conversation(ms, "2026-09-01-100000+1100", None);
    // a meta that won't read: its stamp
    let unreadable = conversation(ms, "2026-08-01-100000+1100", None);
    fs::write(unreadable.join("meta.json"), "not json").unwrap();
    conversation(ms, "z_archive", None);
    fs::create_dir_all(directory(ms).join("not-a-conversation")).unwrap();

    let ids: Vec<String> = list(ms).into_iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "2026-10-01-100000+1100-busy",
            "2026-11-01-100000+1100-old",
            "2026-09-01-100000+1100",
            "2026-08-01-100000+1100",
        ]
    );
    assert!(list(&ms.join("none")).is_empty());
}

#[test]
fn the_wire_view_tells_a_held_conversation_with_no_session_of_ours() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    let busy = conversation(
        ms,
        "2026-11-01-100000+1100-busy",
        Some("2026-11-05T10:00:00+11:00"),
    );
    conversation(
        ms,
        "2026-11-01-110000+1100",
        Some("2026-11-04T10:00:00+11:00"),
    );
    let _lock = hold(&busy);

    let infos = infos(&directory(ms), "here", |_| None, |_| false);
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[0].short, "busy");
    assert_eq!(infos[0].slug.as_deref(), Some("busy"));
    assert!(infos[0].active_elsewhere);
    assert_eq!(infos[0].last_active, Some(1_793_833_200));
    assert_eq!(infos[1].short, "110000");
    assert_eq!(infos[1].slug, None);
    assert!(!infos[1].active_elsewhere);
    assert_eq!(infos[1].about, None);

    // ours: a session names it, so it isn't "elsewhere"
    let ours = super::infos(
        &directory(ms),
        "here",
        |stamp| (stamp == "2026-11-01-100000+1100").then(|| "s1".to_owned()),
        |_| false,
    );
    assert!(!ours[0].active_elsewhere);
    assert_eq!(ours[0].session.as_deref(), Some("s1"));

    // ours too: no session, but one of our agents still exiting on it
    let exiting = super::infos(
        &directory(ms),
        "here",
        |_| None,
        |stamp| stamp == "2026-11-01-100000+1100",
    );
    assert!(!exiting[0].active_elsewhere);
    assert_eq!(exiting[0].session, None);
}

#[test]
fn when_human_last_spoke_goes_on_the_wire_as_epoch_seconds_and_is_left_out_when_unset() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    let spoken = directory(ms).join("2026-11-01-100000+1100-spoken");
    fs::create_dir_all(&spoken).unwrap();
    fs::write(
        spoken.join("meta.json"),
        serde_json::json!({
            "format":"mica-conversation-meta","version":2,
            "last-active":"2026-11-05T10:00:00+11:00",
            "last-human":"2026-11-05T10:30:00+11:00",
        })
        .to_string(),
    )
    .unwrap();
    conversation(
        ms,
        "2026-11-01-110000+1100-silent",
        Some("2026-11-04T10:00:00+11:00"),
    );

    let infos = infos(&directory(ms), "here", |_| None, |_| false);
    assert_eq!(infos[0].short, "spoken");
    assert_eq!(infos[0].last_human, Some(1_793_835_000));
    let wire = serde_json::to_value(&infos[0]).unwrap();
    assert_eq!(wire["last_human"], 1_793_835_000);
    assert_eq!(infos[1].short, "silent");
    assert_eq!(infos[1].last_human, None);
    let wire = serde_json::to_value(&infos[1]).unwrap();
    assert!(wire.get("last_human").is_none(), "absent, not null");
}

#[test]
fn a_conversation_is_held_by_a_live_lock_alone() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    let dir = conversation(ms, "2026-11-01-100000+1100", None);
    let id = "2026-11-01-100000+1100";
    assert!(!held(ms, id), "no lock");
    assert_eq!(holder(ms, id), None);
    let lock = hold(&dir);
    assert!(held(ms, id));
    assert_eq!(holder(ms, id), Some(std::process::id()));
    lock.release();
    // a lock fd another test's thread has forked into a child lives on, as
    // the child's, until it execs (a few milliseconds, longer under load):
    // so "not held" is waited for, not expected at once
    // (seen: 7.5 ms, with the `process::tests` forking beside it)
    let began = std::time::Instant::now();
    while held(ms, id) && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!held(ms, id), "released");
    assert_eq!(holder(ms, id), None);
    // a record naming a dead pid, with no flock held: not held
    fs::write(
        dir.join("mica.lock"),
        r#"{"format":"mica-conversation-lock","version":1,"pid":2147483000}"#,
    )
    .unwrap();
    assert!(!held(ms, id), "a dead pid");
    assert!(!held(ms, "none"), "no conversation");
}

#[test]
fn a_held_conversation_is_held_since_its_lock_was_taken() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path();
    let id = "2026-11-01-100000+1100";
    let dir = conversation(ms, id, None);
    assert_eq!(held_since(ms, id), None, "no lock");
    let before = std::time::SystemTime::now() - Duration::from_secs(2);
    let _lock = hold(&dir);
    let since = held_since(ms, id).expect("held");
    assert!(since >= before && since <= std::time::SystemTime::now());
}

/// a microspace with an agent store laid out as `layouts` say (`agents`,
/// `convos`, or both), each holding the agent `id`
fn microspace_with(layouts: &[&str], id: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for layout in layouts {
        fs::create_dir_all(root.path().join(".microspace").join(layout).join(id)).unwrap();
    }
    root
}

#[test]
fn the_store_is_agents_when_there_is_one_else_convos() {
    let id = "2026-11-05-100000+1100-tabs";
    for (layouts, want) in [
        (&["agents"][..], "agents"),
        (&["convos"], "convos"),
        (&["agents", "convos"], "agents"),
        (&[], "convos"),
    ] {
        let root = microspace_with(layouts, id);
        let dir = directory(root.path());
        assert_eq!(
            dir,
            root.path().join(".microspace").join(want),
            "{layouts:?}"
        );
        assert_eq!(store(root.path()).dir(), dir);
        assert_eq!(
            store(root.path()).tmp_root(),
            Some(root.path().join("tmp").as_path())
        );
    }
}

#[test]
fn the_same_agents_are_found_in_each_layout() {
    let id = "2026-11-05-100000+1100-tabs";
    for layouts in [&["agents"][..], &["convos"], &["agents", "convos"]] {
        let root = microspace_with(layouts, id);
        let found: Vec<String> = list(root.path())
            .into_iter()
            .map(|found| found.id)
            .collect();
        assert_eq!(found, [id], "{layouts:?}");
        assert!(!held(root.path(), id), "{layouts:?}");
        assert_eq!(holder(root.path(), id), None, "{layouts:?}");
        let _lock = hold(&directory(root.path()).join(id));
        assert!(held(root.path(), id), "{layouts:?}");
        assert_eq!(
            holder(root.path(), id),
            Some(std::process::id()),
            "{layouts:?}"
        );
    }
}

#[test]
fn a_plain_folders_store_follows_the_same_rule() {
    let state = tempfile::tempdir().unwrap();
    let folder = "/home/user/notes";
    let base = state
        .path()
        .join("anonymous")
        .join(microprotocol_util::locations::anonymous_slug(folder));
    assert_eq!(
        anonymous_directory(state.path(), folder),
        base.join("convos")
    );
    fs::create_dir_all(base.join("convos")).unwrap();
    assert_eq!(
        anonymous_directory(state.path(), folder),
        base.join("convos")
    );
    fs::create_dir_all(base.join("agents")).unwrap();
    assert_eq!(
        anonymous_directory(state.path(), folder),
        base.join("agents")
    );
}

const OLD: &str = "2026-11-01-100000+1100-old";
const NOTES: &str = "2026-11-20-100000+1100";
const BUILDER: &str = "2026-11-21-100000+1100";
const CLASHER: &str = "2026-11-22-100000+1100";
const SECOND: &str = "2026-11-25-100000+1100";

/// a package at `rel` under the microspace, with its `agent.json` and a meta
fn package(root: &Path, rel: &str, stamp: &str, name: Option<&str>, about: Option<&str>) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.join("conversation")).unwrap();
    let mut agent = serde_json::json!({"format": "fx-agent", "version": 1, "stamp": stamp});
    if let Some(name) = name {
        agent["name"] = name.into();
    }
    if let Some(about) = about {
        agent["about"] = about.into();
    }
    fs::write(path.join("agent.json"), agent.to_string()).unwrap();
    fs::write(
        path.join("conversation/meta.json"),
        serde_json::json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-20T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
    path
}

/// a microspace with an old-store agent (`old`) and packages: a file agent
/// whose file is gone, a folder agent and its copy, and one whose name the
/// old agent keeps
fn microspace_with_packages() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".microspace/agents")).unwrap();
    conversation(root, OLD, Some("2026-11-01T10:00:00+11:00"));
    package(root, "docs/notes.md.agent-test", NOTES, None, Some("notes.md"));
    package(root, "builder.agent-test", BUILDER, Some("builder"), None);
    package(root, "copies/builder.agent-test", BUILDER, Some("builder"), None);
    package(root, "other/old.agent-test", CLASHER, Some("old"), None);
    dir
}

#[test]
fn packages_are_listed_beside_the_old_store_with_their_notices() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    let infos = infos(&convos, "ms", |_| None, |_| false);
    let of = |stamp: &str| infos.iter().filter(|i| i.stamp == stamp).collect::<Vec<_>>();

    let old = of("2026-11-01-100000+1100");
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].id, OLD);
    assert_eq!((old[0].package.as_deref(), old[0].lost, old[0].copy, old[0].clash), (None, false, false, false));

    let notes = of(NOTES);
    assert_eq!(notes[0].package.as_deref(), Some("docs/notes.md.agent-test"));
    assert!(notes[0].lost);
    // a package's file: its name beside the package, a plain string (084222)
    assert_eq!(notes[0].about, Some(ConversationAbout::Package("notes.md".into())));
    assert_eq!(
        serde_json::to_value(notes[0]).unwrap()["about"],
        serde_json::json!("notes.md")
    );

    let builders = of(BUILDER);
    assert_eq!(builders.len(), 2);
    // two packages of one stamp: both are copies (mitp 7.0.0)
    assert_eq!(builders.iter().filter(|b| b.copy).count(), 2);
    assert!(builders.iter().all(|b| b.package.is_some() && !b.lost));

    let clasher = of(CLASHER);
    assert!(clasher[0].clash);
    assert_eq!(clasher[0].slug, None);

    let (agents, notices) = counts(&convos, &list_in(&convos));
    // notices: the lost one, both copies, the clash
    assert_eq!((agents, notices), (5, 4));
}

#[test]
fn a_newcomer_whose_name_is_taken_yields_to_the_next_free_number() {
    const NEWCOMER: &str = "2026-11-23-100000+1100";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".microspace/agents")).unwrap();
    package(root, "builder.agent-test", BUILDER, Some("builder"), None);
    // a folder agent answers to its folder's name, so the folder holds the name
    package(root, "builder-2.agent-test", CLASHER, Some("builder-2"), None);
    // a file agent of the same name never counts
    package(root, "docs/notes.md.agent-test", NOTES, Some("builder-3"), Some("notes.md"));
    package(root, "moved/builder.agent-test", NEWCOMER, Some("Builder"), None);
    let entries = rescan_in(&directory(root));
    assert_eq!(yielded_name(&entries, NEWCOMER).as_deref(), Some("Builder-3"));
    // the agent already there keeps its name; an unknown stamp has none
    assert_eq!(yielded_name(&entries, CLASHER), None);
    assert_eq!(yielded_name(&entries, "2026-11-24-100000+1100"), None);
}

#[test]
fn a_newcomer_whose_name_is_free_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".microspace/agents")).unwrap();
    package(root, "builder.agent-test", BUILDER, Some("builder"), None);
    package(root, "moved/tester.agent-test", CLASHER, Some("tester"), None);
    package(root, "moved/unnamed.agent-test", NOTES, None, None);
    let entries = rescan_in(&directory(root));
    assert_eq!(yielded_name(&entries, CLASHER), None);
    assert_eq!(yielded_name(&entries, NOTES), None);
}

#[test]
fn short_is_the_display_name_never_the_stamps_time() {
    let dir = microspace_with_packages();
    let root = dir.path();
    let unnamed = "2026-11-21-120000+1100";
    package(root, "docs/tabs.agent-test", unnamed, None, None);
    let convos = directory(root);
    let infos = infos(&convos, "ms", |_| None, |_| false);
    let short = |stamp: &str| infos.iter().find(|i| i.stamp == stamp).map(|i| i.short.clone());
    // the name; else the file agent's file; else the package's folder name
    assert_eq!(short(BUILDER).as_deref(), Some("builder"));
    assert_eq!(short(NOTES).as_deref(), Some("docs/notes.md"));
    assert_eq!(short(unnamed).as_deref(), Some("tabs"));

    // by stamp: the entry a copy is not, else a copy; the package's path
    assert_eq!(entry_by_stamp(&convos, unnamed).map(|e| display_name(&e)).as_deref(), Some("tabs"));
    assert!(entry_by_stamp(&convos, BUILDER).is_some_and(|e| e.copy));
    assert!(entry_by_stamp(&convos, "").is_none());
    assert_eq!(package_of(root, unnamed).as_deref(), Some("docs/tabs.agent-test"));
    assert_eq!(package_of(root, "2026-11-01-100000+1100"), None, "an old-store agent");
    assert_eq!(package_name("ms/tabs.agent-test/"), "tabs");
    assert_eq!(package_name("ms/tabs"), "tabs");
}

#[test]
fn a_package_is_found_by_its_id_and_an_old_agent_by_its_folder() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    assert_eq!(path_in(&convos, OLD), convos.join(OLD));
    let notes = path_in(&convos, "docs/notes.md.agent-test");
    assert!(notes.ends_with("docs/notes.md.agent-test/conversation"), "{notes:?}");
    // nothing answers: the old store's path, held by nobody
    assert_eq!(path_in(&convos, "nothing"), convos.join("nothing"));
    assert!(!held_in(&convos, "docs/notes.md.agent-test"));
    let lock = hold(&notes);
    assert!(held_in(&convos, "docs/notes.md.agent-test"));
    drop(lock);
}

#[test]
fn copies_have_no_session_and_are_never_active_elsewhere() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    let _lock = hold(&path_in(&convos, "copies/builder.agent-test"));
    let infos = infos(&convos, "ms", |stamp| (stamp == BUILDER).then(|| "s1".to_owned()), |_| false);
    let builders: Vec<_> = infos.iter().filter(|i| i.stamp == BUILDER).collect();
    assert_eq!(builders.len(), 2);
    for copy in builders {
        assert!(copy.copy);
        assert_eq!((copy.session.as_ref(), copy.active_elsewhere), (None, false));
    }
}

#[test]
fn lookups_use_the_last_scan_and_scan_again_on_a_miss() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    assert_eq!(list_in(&convos).len(), 5);
    // a package added after the scan: a listing keeps to the scan
    let later = "2026-11-24-100000+1100";
    package(dir.path(), "later.agent-test", later, Some("later"), None);
    assert_eq!(list_in(&convos).len(), 5);
    // its lock is probed afresh, though
    let lock = hold(&path_in(&convos, OLD));
    assert!(list_in(&convos).iter().any(|e| e.id == OLD && e.held));
    drop(lock);
    // a package's folder gone: a hit on it is a miss, and scans again
    fs::remove_dir_all(dir.path().join("other")).unwrap();
    assert!(known_where(&convos, |e| e.stamp == CLASHER).is_empty());
    assert_eq!(list_in(&convos).len(), 5);
    fs::remove_dir_all(dir.path().join("later.agent-test")).unwrap();
    rescan_in(&convos);
    // a package added since: the miss scans again, and keeps it
    let late = "2026-11-23-100000+1100";
    package(dir.path(), "late.agent-test", late, Some("late"), None);
    shared(&convos, |(_, _, _, at)| *at = Some(Instant::now() - MISS_RESCAN_GAP - Duration::from_secs(1)));
    assert_eq!(known_where(&convos, |e| e.stamp == late)[0].package.as_deref(), Some("late.agent-test"));
    // a rescan sees what is on disk
    assert_eq!(rescan_in(&convos).len(), 5);
}

#[test]
fn a_file_agent_is_lost_or_found_again_without_a_scan() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    let notes_lost = || list_in(&convos).iter().find(|e| e.stamp == NOTES).unwrap().lost;
    assert!(notes_lost());
    // its file comes back: found at the next listing
    fs::write(dir.path().join("docs/notes.md"), "notes").unwrap();
    assert!(!notes_lost());
    // and goes again: lost again
    fs::remove_file(dir.path().join("docs/notes.md")).unwrap();
    assert!(notes_lost());
}

#[test]
fn a_bare_about_is_a_file_and_anything_unreadable_a_folder() {
    let about = about_of(Some(&Value::String("notes.md".into())));
    assert!(matches!(about, About::File { ref path, .. } if path == "notes.md"));
    assert_eq!(about_of(Some(&Value::String(String::new()))), About::Folder);
    assert_eq!(about_of(None), About::Folder);
    assert_eq!(about_of(Some(&serde_json::json!(7))), About::Folder);
}

#[test]
fn a_listing_without_a_microspace_has_no_packages() {
    let state = tempfile::tempdir().unwrap();
    let convos = anonymous_directory(state.path(), "/home/user/notes");
    assert_eq!(root_of(&convos), None);
    let dir = microspace_with_packages();
    assert_eq!(root_of(&directory(dir.path())), Some(dir.path()));
}

#[test]
fn an_agent_migrated_out_of_a_skipped_folder_says_where_it_was_placed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("tmp/x")).unwrap();
    let id = "2026-11-02-100000+1100-tidy";
    let stamp = "2026-11-02-100000+1100";
    let old = directory(root).join(id);
    // an agent to the crate: it has segments
    fs::create_dir_all(old.join("segments")).unwrap();
    fs::write(
        old.join("meta.json"),
        serde_json::json!({"format":"mica-conversation-meta","version":2,"home":"tmp/x","last-active":"2026-11-02T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
    let convos = directory(root);
    let mut moved = Vec::new();
    let migration = migrate_in(&convos, "test", |m| moved.push(m.stamp.clone())).expect("a migration");
    assert_eq!(moved, [stamp]);
    assert!(migration.left.is_empty(), "{:?}", migration.left);
    // once done, nothing more to do
    assert!(migrate_in(&convos, "test", |_| {}).is_none());
    let entries = list_in(&convos);
    let entry = entries.iter().find(|e| e.stamp == stamp).expect("the package");
    assert_eq!(entry.package.as_deref(), Some("tidy.agent-test"));
    let note = placed_in(&convos, entry).expect("a note");
    assert!(note.contains("$/tmp"), "{note}");
    assert_eq!(placed_of(&convos, stamp), Some(note.clone()));
    assert_eq!(counts(&convos, &entries), (1, 1));
    // its first resume: MICA tells it and clears the meta's note; the
    // fallback is still its place, so the note stays
    let meta_path = entry.path.join("meta.json");
    let text = fs::read_to_string(&meta_path).unwrap();
    let mut meta: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(meta.as_object_mut().unwrap().remove(RESUME_NOTE_KEY).is_some(), "{meta}");
    fs::write(&meta_path, meta.to_string()).unwrap();
    assert_eq!(placed_in(&convos, entry).as_deref(), Some(note.as_str()));
    assert_eq!(counts(&convos, &entries), (1, 1));
    // moved on purpose (by hand, seen by a rescan): the note goes, though the
    // meta's (here put back) moved with it
    fs::write(&meta_path, &text).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::rename(root.join("tidy.agent-test"), root.join("docs/tidy.agent-test")).unwrap();
    let entries = rescan_in(&convos);
    let entry = entries.iter().find(|e| e.stamp == stamp).expect("the package, moved");
    assert_eq!(entry.package.as_deref(), Some("docs/tidy.agent-test"));
    assert_eq!(placed_in(&convos, entry), None);
    assert_eq!(placed_of(&convos, stamp), None);
    assert_eq!(counts(&convos, &entries), (1, 0));
}

#[test]
fn a_miss_never_scans_on_the_callers_thread_but_known_fresh_does_after_the_gap_214230() {
    let dir = microspace_with_packages();
    let root = dir.path();
    let convos = directory(root);
    package(root, "first.agent-test", BUILDER, Some("first"), None);
    rescan_in(&convos);
    // with the rescanner running, a package made after the scan is not found
    // by a plain lookup, ever
    OWNERS.lock().unwrap().0.push(7);
    OWNERS.lock().unwrap().1.get_or_insert_with(Default::default).insert(convos.clone(), 7);
    package(root, "second.agent-test", SECOND, Some("second"), None);
    assert!(known_where(&convos, |entry| entry.stamp == SECOND).is_empty());
    // a hit still answers
    assert!(!known_where(&convos, |entry| entry.stamp == BUILDER).is_empty());
    // an acting lookup within the gap of the last scan answers from it too
    assert!(known_fresh(&convos, |entry| entry.stamp == SECOND).is_empty());
    // once the last scan is older than the gap, its miss rescans and finds it
    shared(&convos, |(_, _, _, at)| {
        *at = Some(Instant::now() - MISS_RESCAN_GAP - Duration::from_millis(1));
    });
    assert_eq!(known_fresh(&convos, |entry| entry.stamp == SECOND).len(), 1);
    // and the plain lookup now sees it, from the kept scan
    assert_eq!(known_where(&convos, |entry| entry.stamp == SECOND).len(), 1);
    stop(7);
}

#[test]
fn a_lookup_of_a_stamp_the_scan_lacks_runs_no_scan_even_past_the_gap_214230() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    rescan_in(&convos);
    shared(&convos, |(_, _, _, at)| {
        *at = Some(Instant::now() - MISS_RESCAN_GAP - Duration::from_secs(60));
    });
    let scans = shared(&convos, |(_, _, scans, _)| *scans);
    // with the rescanner running (it renews the kept scan), an archived
    // agent's stamp is a plain miss, as the hot callers see it
    OWNERS.lock().unwrap().0.push(7);
    OWNERS.lock().unwrap().1.get_or_insert_with(Default::default).insert(convos.clone(), 7);
    assert!(entry_by_stamp(&convos, "2026-01-01-000000+0000").is_none());
    assert!(package_of(dir.path(), "2026-01-01-000000+0000").is_none());
    assert!(placed_of(&convos, "2026-01-01-000000+0000").is_none());
    stop(7);
    assert_eq!(shared(&convos, |(_, _, scans, _)| *scans), scans);
}

#[test]
fn an_entry_whose_folder_is_gone_drops_out_of_a_lookup_214230() {
    let dir = microspace_with_packages();
    let root = dir.path();
    let convos = directory(root);
    package(root, "solo.agent-test", SECOND, Some("solo"), None);
    let entries = rescan_in(&convos);
    let path = entries.iter().find(|e| e.stamp == SECOND).unwrap().path.clone();
    fs::remove_dir_all(names::package_of(&path).unwrap_or(&path)).unwrap();
    assert!(known_where(&convos, |entry| entry.stamp == SECOND).is_empty());
}

#[test]
fn a_package_with_no_conversation_folder_does_not_make_every_listing_a_rescan_134333() {
    let dir = microspace_with_packages();
    let root = dir.path();
    let convos = directory(root);
    package(root, "bare.agent-test", SECOND, Some("bare"), None);
    let entries = rescan_in(&convos);
    let path = entries.iter().find(|e| e.stamp == SECOND).unwrap().path.clone();
    // the package stays, its `conversation/` is not there
    let _ = fs::remove_dir_all(&path);
    let scans = caller_scans(&convos);
    list_in(&convos);
    list_in(&convos);
    assert_eq!(caller_scans(&convos), scans);
}

#[test]
fn the_workers_rescan_swaps_in_a_package_made_since_the_last_scan_214230() {
    let dir = microspace_with_packages();
    let root = dir.path();
    let convos = directory(root);
    package(root, "first.agent-test", BUILDER, Some("first"), None);
    rescan_in(&convos);
    package(root, "second.agent-test", SECOND, Some("second"), None);
    // the worker's pass finds the new package and swaps it in
    OWNERS.lock().unwrap().1.get_or_insert_with(Default::default).insert(convos.clone(), 8);
    rescan_kept(8);
    stop(8);
    assert_eq!(known_where(&convos, |entry| entry.stamp == SECOND).len(), 1);
}

#[test]
fn a_listing_reads_the_packages_the_scan_kept_not_the_stores_lock_065150() {
    let dir = microspace_with_packages();
    let convos = directory(dir.path());
    assert!(kept_packages(&convos).is_none());
    rescan_in(&convos);
    // a scan keeps the packages it found, so `list_in` never waits on the store's lock
    // (the rescanner holds it for a whole scan)
    assert!(!kept_packages(&convos).expect("the scan kept its packages").is_empty());
    assert_eq!(list_in(&convos).len(), 5);
}

#[test]
fn a_package_the_store_scanned_itself_shows_in_the_packages_a_listing_reads_065150() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".microspace/agents")).unwrap();
    let convos = directory(dir.path());
    rescan_in(&convos);
    assert!(scanned_packages(&convos).is_empty());
    package(dir.path(), "late.agent-test", BUILDER, Some("late"), None);
    // a scan made by the store itself (as `scratch::held_conversation` does), not the rescanner's
    store_in(&convos).rescan();
    assert_eq!(scanned_packages(&convos).len(), 1);
    // while the rescanner scans, the hub's thread reads the kept copy, not the store's lock
    SCANNING.lock().unwrap().insert(convos.clone());
    assert_eq!(scanned_packages(&convos).len(), 1);
    SCANNING.lock().unwrap().remove(&convos);
}
