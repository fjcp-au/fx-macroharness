//! The browse requests through the hub (fx-microprotocol's `docs/browse.md`):
//! `list-dir` (the bound, the order of entries, the dot files, an entry the
//! disk won't describe) and `conversation-history` (paging to the end, the
//! replay's caps, a bad cursor, two microspaces holding one name); each
//! answer to the requester alone.

use std::os::unix::fs::symlink;

use microprotocol::browse::{Kind, Refusal};
use microprotocol::entry::Entry;
use microprotocol::segment::Writer;
use microprotocol_util::clock::LocalTime;

use super::*;
use macroharness_spaces::microspaces::canonical_folder;

const CONVO: &str = "2026-11-14-060509+1100-proxy";

fn ask(client: &Watcher, request: Value) -> Outbound {
    client.send(request);
    client.next()
}

fn listing(answer: Outbound) -> (String, String, Vec<(String, Kind)>) {
    match answer {
        Outbound::DirListing {
            microspace,
            path,
            entries,
            ..
        } => (
            microspace,
            path,
            entries
                .into_iter()
                .map(|found| (found.name, found.kind))
                .collect(),
        ),
        other => panic!("not a listing: {other:?}"),
    }
}

fn refusal(answer: Outbound) -> (Refusal, String) {
    match answer {
        Outbound::BrowseRefused {
            reason, message, ..
        } => (reason, message),
        other => panic!("not a refusal: {other:?}"),
    }
}

fn names(entries: &[(String, Kind)]) -> Vec<&str> {
    entries.iter().map(|(name, _)| name.as_str()).collect()
}

fn anonymous_browse_rig() -> Rig {
    Rig::with(|settings| {
        let ms = settings.root.join("ms").display().to_string();
        settings.anonymous = true;
        settings.folders = vec![canonical_folder(&ms).unwrap()];
        settings.state_dir = settings.root.join("state");
    })
}

fn folder(rig: &Rig, at: &str) -> String {
    let dir = rig.root.path().join(at);
    std::fs::create_dir_all(&dir).unwrap();
    canonical_folder(&dir.display().to_string()).unwrap()
}

/// a conversation of `entries` bodies (JSON objects, no `seq`) in `convos`
fn conversation(convos: &Path, name: &str, entries: &[Value]) -> PathBuf {
    let dir = convos.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let mut writer = Writer::create(&dir, &LocalTime::now()).unwrap();
    for body in entries {
        writer
            .append(&Entry::parse(&body.to_string()).unwrap())
            .unwrap();
    }
    dir
}

/// a conversation of a user and an assistant turn, then a turn with a
/// tool call and its (long) result, then a few more messages
fn record() -> Vec<Value> {
    let at = "2026-11-14T06:10:00+11:00";
    let say = |kind: &str, text: &str| json!({"kind": kind, "at": at, "text": text});
    vec![
        say("user", "one"),
        say("assistant", "two"),
        say("user", "three"),
        say("assistant", "four"),
        json!({"kind": "tool_call", "at": at, "id": "c1", "name": "read-file", "arguments": {"path": "x"}}),
        json!({"kind": "tool_result", "at": at, "id": "c1", "content": "y".repeat(10_000)}),
        say("assistant", "six"),
        say("user", "seven"),
        say("assistant", "eight"),
        say("user", "nine"),
    ]
}

fn page(answer: Outbound) -> (Vec<Entry>, Option<String>, bool) {
    match answer {
        Outbound::HistoryPage {
            entries,
            before,
            more,
            ..
        } => (entries, before, more),
        other => panic!("not a page: {other:?}"),
    }
}

fn seqs(entries: &[Entry]) -> Vec<u64> {
    entries.iter().map(|entry| entry.seq().unwrap()).collect()
}

#[test]
fn a_listing_has_folders_first_then_files_by_name_without_the_dot_files() {
    let rig = Rig::new();
    let root = rig.root.path();
    for dir in ["Zed", "alpha", ".git"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in ["b.txt", "A.txt", ".env"] {
        std::fs::write(root.join(file), "hello").unwrap();
    }
    let client = rig.client();

    let (microspace, path, entries) = listing(ask(
        &client,
        json!({"type":"list-dir","req":"d","microspace":"."}),
    ));
    assert_eq!((microspace.as_str(), path.as_str()), (".", "."));
    assert_eq!(
        names(&entries),
        ["alpha", "ms", "Zed", "A.txt", "b.txt", "file"]
    );
    let kinds: Vec<Kind> = entries.iter().map(|(_, kind)| *kind).collect();
    assert_eq!(
        kinds,
        [
            Kind::Folder,
            Kind::Microspace,
            Kind::Folder,
            Kind::File,
            Kind::File,
            Kind::File
        ]
    );

    let (_, _, entries) = listing(ask(
        &client,
        json!({"type":"list-dir","microspace":".","dot_files":true}),
    ));
    assert_eq!(
        names(&entries),
        [".git", "alpha", "ms", "Zed", ".env", "A.txt", "b.txt", "file"]
    );

    // below the base: its normalised path, and a file's size and time
    let (microspace, path, entries) = listing(ask(
        &client,
        json!({"type":"list-dir","microspace":"ms","path":"./docs/../docs/"}),
    ));
    assert_eq!((microspace.as_str(), path.as_str()), ("ms", "docs"));
    assert!(entries.is_empty());
    std::fs::write(root.join("ms/docs/n.md"), "12345").unwrap();
    let answer = ask(
        &client,
        json!({"type":"list-dir","req":"e","microspace":"ms","path":"docs"}),
    );
    let Outbound::DirListing { req, entries, .. } = answer else {
        panic!("not a listing")
    };
    assert_eq!(req.as_deref(), Some("e"));
    assert_eq!(entries[0].size, 5);
    assert!(entries[0].modified.len() == 25 && entries[0].modified.contains('T'));
}

#[test]
fn a_link_lists_as_other_and_is_never_followed() {
    let rig = Rig::new();
    symlink("nowhere", rig.root.path().join("ms/broken")).unwrap();
    symlink("docs", rig.root.path().join("ms/linked")).unwrap();
    let client = rig.client();
    let answer = ask(&client, json!({"type":"list-dir","microspace":"ms"}));
    let Outbound::DirListing { entries, .. } = answer else {
        panic!("not a listing")
    };
    let broken = entries.iter().find(|found| found.name == "broken").unwrap();
    assert_eq!(
        (broken.kind, broken.size, broken.modified.as_str()),
        (Kind::Other, 0, "")
    );
    let linked = entries.iter().find(|found| found.name == "linked").unwrap();
    assert_eq!(linked.kind, Kind::Other);
    let docs = entries.iter().find(|found| found.name == "docs").unwrap();
    assert_eq!(docs.kind, Kind::Folder);
}

#[test]
fn the_bound_is_the_macrospace_and_no_link_is_followed() {
    let rig = Rig::new();
    let root = rig.root.path();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("secret")).unwrap();
    symlink(outside.path(), root.join("ms/out")).unwrap();
    symlink(root.join("ms/docs"), root.join("ms/in")).unwrap();
    std::fs::write(root.join("ms/docs/f.txt"), "x").unwrap();
    let client = rig.client();
    let list = |microspace: &str, path: &str| {
        ask(
            &client,
            json!({"type":"list-dir","microspace":microspace,"path":path}),
        )
    };

    // a link out, the folder it leads to, and a link inside: all refused,
    // naming where they lead
    let (reason, message) = refusal(list("ms", "out"));
    assert_eq!(reason, Refusal::Outside);
    assert!(
        message.contains(&outside.path().display().to_string()),
        "{message}"
    );
    assert_eq!(refusal(list("ms", "out/secret")).0, Refusal::Outside);
    let (reason, message) = refusal(list("ms", "in"));
    assert_eq!(reason, Refusal::Outside);
    assert!(message.contains("is a link"), "{message}");
    let (_, _, entries) = listing(list("ms", "docs"));
    assert_eq!(names(&entries), ["f.txt"]);

    // a climbing or absolute path is no path; an absolute base is no location
    assert_eq!(refusal(list("ms", "../..")).0, Refusal::BadPath);
    assert_eq!(refusal(list("ms", "/etc")).0, Refusal::BadPath);
    assert_eq!(
        refusal(list(&outside.path().display().to_string(), ".")).0,
        Refusal::Outside
    );
    assert_eq!(refusal(list("..", ".")).0, Refusal::Outside);

    // what is not there, and what is no folder
    assert_eq!(refusal(list("ms", "nope")).0, Refusal::NotFound);
    assert_eq!(refusal(list("nope", ".")).0, Refusal::NotFound);
    assert_eq!(refusal(list("ms", "docs/f.txt")).0, Refusal::NotAFolder);
}

#[test]
fn the_scratch_macrospace_is_a_base_too() {
    let rig = Rig::new();
    let client = rig.client();
    let (location, _, _) = rig.scratch_new(&client, Some("trip"));
    std::fs::create_dir(PathBuf::from(&location).join("notes")).unwrap();
    let (microspace, _, entries) = listing(ask(
        &client,
        json!({"type":"list-dir","microspace":location}),
    ));
    assert_eq!(
        microspace,
        std::fs::canonicalize(&location)
            .unwrap()
            .display()
            .to_string()
    );
    assert!(names(&entries).contains(&"notes"));
}

#[test]
fn without_a_macrospace_the_bound_is_the_windows_folders() {
    let rig = anonymous_browse_rig();
    let root = rig.root.path();
    let other = folder(&rig, "elsewhere");
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), root.join("ms/out")).unwrap();
    let ms = canonical_folder(&root.join("ms").display().to_string()).unwrap();
    let client = rig.client();

    let (microspace, _, entries) =
        listing(ask(&client, json!({"type":"list-dir","microspace":ms})));
    assert_eq!(microspace, ms);
    assert_eq!(names(&entries), ["docs", "out"]);
    assert_eq!(
        refusal(ask(
            &client,
            json!({"type":"list-dir","microspace":ms,"path":"out"})
        ))
        .0,
        Refusal::Outside
    );
    // a folder the window doesn't list, and "the macrospace root"
    assert_eq!(
        refusal(ask(&client, json!({"type":"list-dir","microspace":other}))).0,
        Refusal::Outside
    );
    assert_eq!(
        refusal(ask(&client, json!({"type":"list-dir","microspace":"."}))).0,
        Refusal::Outside
    );
}

#[test]
fn a_conversation_pages_back_to_its_start_as_a_replay_is_capped() {
    let rig = Rig::new();
    let convos = rig.root.path().join("ms/.microspace/convos");
    conversation(&convos, CONVO, &record());
    let client = rig.client();
    let other = rig.client();
    let ask_page = |before: Option<&str>| {
        let mut request =
            json!({"type":"conversation-history","req":"h","conversation":CONVO,"limit":3});
        if let Some(before) = before {
            request["before"] = json!(before);
        }
        client.send(request);
        page(client.next())
    };

    // newest first, each page oldest first; a page never starts inside a turn
    let (newest, before, more) = ask_page(None);
    assert_eq!(seqs(&newest), [8, 9, 10]);
    assert!(more);
    let mut all = newest;
    let mut cursor = before;
    let mut pages = 1;
    while let Some(here) = cursor.clone() {
        let (older, before, more) = ask_page(Some(&here));
        assert_eq!(more, before.is_some());
        assert!(
            !matches!(older[0].kind(), "tool_call" | "tool_result" | "approval"),
            "starts inside a turn: {older:?}"
        );
        all = older.into_iter().chain(all).collect();
        cursor = before;
        pages += 1;
    }
    assert_eq!(seqs(&all), (1..=10).collect::<Vec<u64>>());
    assert!(pages >= 3);

    // the field cap, and no `native`
    let result = all
        .iter()
        .find(|entry| entry.kind() == "tool_result")
        .unwrap();
    assert_eq!(result.get("truncated"), Some(&json!(true)));
    assert!(result.str_field("content").contains("bytes left out"));

    // the default limit is the replay's: the whole short record at once
    client.send(json!({"type":"conversation-history","req":"all","conversation":CONVO}));
    let (everything, before, more) = page(client.next());
    assert_eq!(everything.len(), 10);
    assert_eq!((before, more), (None, false));

    // the answers went to the requester alone
    other.send(json!({"type":"ping","req":"p"}));
    assert!(matches!(other.next(), Outbound::Pong { .. }));
}

#[test]
fn a_cursor_is_for_its_conversation_and_segment_only() {
    let rig = Rig::new();
    let convos = rig.root.path().join("ms/.microspace/convos");
    conversation(&convos, CONVO, &record());
    conversation(&convos, "2026-11-14-070000+1100", &record());
    let client = rig.client();
    // both have moved into packages: the page names the one asked for, not
    // its package's `conversation/`
    let first = ask(
        &client,
        json!({"type":"conversation-history","conversation":CONVO,"limit":3}),
    );
    assert!(
        matches!(&first, Outbound::HistoryPage { conversation, .. } if conversation == CONVO),
        "{first:?}"
    );
    let (_, before, _) = page(first);
    let cursor = before.unwrap();

    let refused = |conversation: &str, before: &str| {
        refusal(ask(
            &client,
            json!({"type":"conversation-history","conversation":conversation,"before":before}),
        ))
        .0
    };
    assert_eq!(refused(CONVO, "nonsense"), Refusal::BadCursor);
    assert_eq!(refused(CONVO, ""), Refusal::BadCursor);
    assert_eq!(refused(CONVO, "h1:x:y:1"), Refusal::BadCursor);
    assert_eq!(
        refused("2026-11-14-070000+1100", &cursor),
        Refusal::BadCursor
    );
    // a compaction has replaced the segment the cursor was for
    let mut parts: Vec<&str> = cursor.splitn(4, ':').collect();
    parts[2] = "2000-01-01T000000Z.jsonl";
    assert_eq!(refused(CONVO, &parts.join(":")), Refusal::BadCursor);
    // the name's slug is no part of the identity
    let renamed = "2026-11-14-060509+1100-other";
    assert!(matches!(
        ask(
            &client,
            json!({"type":"conversation-history","conversation":renamed,"before":cursor})
        ),
        Outbound::HistoryPage { .. }
    ));
}

#[test]
fn an_old_folder_s_page_keeps_the_folder_s_name() {
    let rig = Rig::new();
    let convos = rig.root.path().join("ms/.microspace/convos");
    conversation(&convos, CONVO, &record());
    let client = rig.client();
    // the first ask opens the microspace, which migrates it once
    let first = ask(
        &client,
        json!({"type":"conversation-history","conversation":CONVO,"limit":3}),
    );
    assert!(matches!(first, Outbound::HistoryPage { .. }), "{first:?}");
    // an old agent folder, made after the migration, stays one
    let old = "2026-11-14-070000+1100-old";
    conversation(&convos, old, &record());

    // asked by its stamp alone, the page names the folder
    let answer = ask(
        &client,
        json!({"type":"conversation-history","conversation":"2026-11-14-070000+1100","limit":3}),
    );
    assert!(
        matches!(&answer, Outbound::HistoryPage { conversation, .. } if conversation == old),
        "{answer:?}"
    );
    assert!(convos.join(old).is_dir(), "still an old folder");
}

#[test]
fn a_conversation_two_microspaces_hold_is_named_by_its_microspace() {
    let rig = Rig::new();
    let root = rig.root.path();
    std::fs::create_dir_all(root.join("ms2/.microspace")).unwrap();
    conversation(&root.join("ms/.microspace/convos"), CONVO, &record());
    let client = rig.client();
    let page_of = |microspace: Option<&str>| {
        let mut request = json!({"type":"conversation-history","conversation":CONVO});
        if let Some(microspace) = microspace {
            request["microspace"] = json!(microspace);
        }
        ask(&client, request)
    };

    // the only holder is found without being named
    assert_eq!(page(page_of(None)).0.len(), 10);
    // and by its stamp alone, as a file session's summary names it
    let by_stamp = json!({"type":"conversation-history","conversation":"2026-11-14-060509+1100"});
    assert_eq!(page(ask(&client, by_stamp)).0.len(), 10);

    conversation(&root.join("ms2/.microspace/convos"), CONVO, &record()[..2]);
    let (reason, message) = refusal(page_of(None));
    assert_eq!(reason, Refusal::NotFound);
    assert!(
        message.contains("ms") && message.contains("ms2"),
        "{message}"
    );
    assert_eq!(page(page_of(Some("ms"))).0.len(), 10);
    assert_eq!(page(page_of(Some("ms2"))).0.len(), 2);

    // what is not there, and what is no conversation's name
    assert_eq!(
        refusal(ask(
            &client,
            json!({"type":"conversation-history","conversation":"2026-01-01-000000+1100"})
        ))
        .0,
        Refusal::NotFound
    );
    for name in ["../ms2", "z_archive", ".hidden", "", "a/b"] {
        assert_eq!(
            refusal(ask(
                &client,
                json!({"type":"conversation-history","conversation":name,"microspace":"ms"})
            ))
            .0,
            Refusal::NotFound,
            "{name:?}"
        );
    }
    assert_eq!(
        refusal(page_of(Some("/etc"))).0,
        Refusal::Outside,
        "a base the window doesn't serve"
    );
}

#[test]
fn a_conversation_linked_out_of_the_macrospace_is_outside() {
    let rig = Rig::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let real = conversation(elsewhere.path(), CONVO, &record());
    let convos = rig.root.path().join("ms/.microspace/convos");
    std::fs::create_dir_all(&convos).unwrap();
    symlink(&real, convos.join(CONVO)).unwrap();
    let client = rig.client();
    assert_eq!(
        refusal(ask(
            &client,
            json!({"type":"conversation-history","conversation":CONVO,"microspace":"ms"})
        ))
        .0,
        Refusal::Outside
    );
}

#[test]
fn a_new_conversation_has_an_empty_page_and_a_damaged_one_fails() {
    let rig = Rig::new();
    let convos = rig.root.path().join("ms/.microspace/convos");
    std::fs::create_dir_all(convos.join(CONVO)).unwrap();
    let damaged = "2026-11-14-080000+1100";
    let dir = convos.join(damaged);
    std::fs::create_dir_all(dir.join("segments")).unwrap();
    std::fs::write(
        dir.join("segments/2026-11-14T080000Z.jsonl"),
        "not a header\n",
    )
    .unwrap();
    let client = rig.client();
    let (entries, before, more) = page(ask(
        &client,
        json!({"type":"conversation-history","conversation":CONVO}),
    ));
    assert_eq!((entries.len(), before, more), (0, None, false));
    assert_eq!(
        refusal(ask(
            &client,
            json!({"type":"conversation-history","conversation":damaged})
        ))
        .0,
        Refusal::Failed
    );
}

#[test]
fn a_plain_folders_conversation_is_read_from_the_state_dir() {
    let rig = anonymous_browse_rig();
    let ms = canonical_folder(&rig.root.path().join("ms").display().to_string()).unwrap();
    // `ms` holds a `.microspace`: its conversations are its own
    conversation(
        &rig.root.path().join("ms/.microspace/convos"),
        CONVO,
        &record(),
    );
    let plain = folder(&rig, "plain");
    let convos = macroharness_spaces::conversations::anonymous_directory(
        &rig.root.path().join("state"),
        &plain,
    );
    conversation(&convos, "2026-11-14-090000+1100", &record());
    // the rig lists only `ms`: list the plain folder too
    let client = rig.client();
    client.send(json!({"type":"add-folder","path":plain}));
    client.send(json!({"type":"ping","req":"p"}));
    while !matches!(client.next(), Outbound::Pong { .. }) {}
    let (entries, _, _) = page(ask(
        &client,
        json!({"type":"conversation-history","conversation":"2026-11-14-090000+1100","microspace":plain}),
    ));
    assert_eq!(entries.len(), 10);
    let (entries, _, _) = page(ask(
        &client,
        json!({"type":"conversation-history","conversation":CONVO,"microspace":ms}),
    ));
    assert_eq!(entries.len(), 10);
}

/// an old folder's lock held by `file` (a live session's), until it drops
fn hold_lock(old: &Path) -> std::fs::File {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(old.join("mica.lock"))
        .unwrap();
    // SAFETY: flock on a descriptor this test owns
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    file
}

/// 214230: an agent the migration left (held by a live session) is tried
/// again at the next start; one made after a clean migration is not, a start
/// migrating only the first time
#[test]
fn a_start_migrates_an_agent_left_unmoved_and_no_other_old_folder() {
    let rig = Rig::new();
    let convos = rig.root.path().join("ms/.microspace/convos");
    let held = conversation(&convos, CONVO, &record());
    let lock = hold_lock(&held);
    let client = rig.client();
    client.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert!(matches!(client.next(), Outbound::Rescanned { .. }));
    assert!(matches!(client.next(), Outbound::Conversations { .. }));
    assert!(held.is_dir(), "held by a live session: left in the old store");
    drop(lock);
    // the next start tries it again
    let _first = rig.start(&client);
    assert!(!held.exists(), "moved at the start");
    // an old folder made after a clean migration stays for the next rescan
    let later = conversation(&convos, "2026-11-14-070000+1100-later", &record());
    let _second = rig.start(&client);
    assert!(later.is_dir(), "a clean store is not migrated at a start");
}

/// 214230: a start's setup makes no scan on the hub's thread: the kept
/// scan answers, the rescanner renews it
#[test]
fn a_start_makes_no_scan_of_its_stores() {
    let rig = Rig::with(|settings| settings.relist = Duration::from_secs(3600));
    let convos = rig.root.path().join("ms/.microspace/convos");
    let client = rig.client();
    client.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert!(matches!(client.next(), Outbound::Rescanned { .. }));
    assert!(matches!(client.next(), Outbound::Conversations { .. }));
    let before = macroharness_spaces::conversations::caller_scans(&convos);
    assert!(before > 0);
    let _started = rig.start(&client);
    assert_eq!(
        macroharness_spaces::conversations::caller_scans(&convos),
        before,
        "a start scanned the store"
    );
}
