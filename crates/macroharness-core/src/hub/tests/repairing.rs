//! Re-pairing through the hub (fx-microprotocol's docs/file-sessions.md,
//! "Re-pairing"): the `repair` request for an orphan and for a folder
//! conversation, each refusal with its reason; a file copied over its old
//! place found again by its content, as the follow finds it; `relink` with
//! a directory accepting a proposal; the hash an editor's save records; the
//! records the start makes.

use std::time::SystemTime;

use microprotocol::file_session::About;
use microprotocol::repair::RepairReason;
use microprotocol::segment;
use microprotocol_util::clock::LocalTime;

use super::files::{conversation, convos, files_rig, index, relink_line, A, B};
use super::*;
use macroharness_spaces::files;
use macroharness_spaces::ident;

const BODY: &str =
    "a file with enough in it to be worth searching for by its content, twice over\n";

const FOLDER: &str = "2026-11-14-090000+1100";

fn repair_line(conversation: &str) -> Value {
    json!({"type":"repair","req":"r","conversation":conversation,"location":"ms"})
}

/// a refusal's reason and message
fn refusal(answer: Outbound) -> (Option<String>, String) {
    let Outbound::Error {
        reason, message, ..
    } = answer
    else {
        panic!("not refused: {answer:?}")
    };
    (code(reason), message)
}

/// a reason as it goes on the wire (a code a relink and a repair share reads
/// back as a relink's)
fn code(reason: Option<macroharness_wire::wire::Reason>) -> Option<String> {
    let value = serde_json::to_value(reason?).unwrap();
    value.as_str().map(str::to_owned)
}

fn reason(reason: RepairReason) -> Option<String> {
    code(Some(reason.into()))
}

/// an orphan `id` that was `path` with `BODY` in it, the file gone, and the
/// index without it
fn orphan(root: &Path, id: &str, path: &str) {
    let ms = root.join("ms");
    std::fs::write(ms.join(path), BODY).unwrap();
    conversation(root, id, &files::linked(&ms, path));
    std::fs::remove_file(ms.join(path)).unwrap();
    files::orphan(&convos(root), id).unwrap();
    let index = microharness_convos::Store::new(convos(root)).rebuild_files_index();
    files::save_index(&convos(root), &index).unwrap();
}

/// the notices in a conversation's transcript
/// the notices of a transcript, waiting up to 5 s for the first: the hub
/// notes a move just after it sends `relinked`, so a test reading at once
/// races it under load
fn notices(root: &Path, id: &str) -> Vec<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let found = notices_now(root, id);
        if !found.is_empty() || std::time::Instant::now() >= deadline {
            return found;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// read where the conversation is now: the hub's first listing may have
/// moved it from the old store into a package
fn notices_now(root: &Path, id: &str) -> Vec<String> {
    segment::load(&macroharness_spaces::conversations::path_in(&convos(root), id))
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

/// the conversation `id` has a transcript, so a note can be added to it
/// (where it is now: the hub may have moved it into a package already)
fn transcript(root: &Path, id: &str) {
    let at = macroharness_spaces::conversations::path_in(&convos(root), id);
    segment::Writer::create(&at, &LocalTime::at(SystemTime::now())).unwrap();
}

#[test]
fn a_repair_that_cannot_be_done_is_refused_with_its_reason_and_changes_nothing() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    orphan(&root, &id, "docs/gone.md");
    let linked = format!("{B}-linked");
    conversation(
        &root,
        &linked,
        &files::linked(&root.join("ms"), "docs/a.md"),
    );
    let client = rig.client();
    let before = std::fs::read_to_string(convos(&root).join(&id).join("meta.json")).unwrap();

    // no such conversation
    client.send(repair_line("2030-01-01-000000+1100"));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::NotFound));
    assert!(message.contains("no conversation"), "{message}");

    // a linked file has nothing to repair
    client.send(repair_line(B));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::NotAnOrphan));
    assert!(message.contains("nothing to repair"), "{message}");

    // nothing in the microspace fits
    client.send(repair_line(A));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::NoMatch));
    assert!(message.contains("docs/gone.md"), "{message}");

    // another session holds it
    let lock = super::hold(&convos(&root).join(&id));
    std::fs::write(root.join("ms/docs/back.md"), BODY).unwrap();
    client.send(repair_line(A));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::HeldElsewhere));
    assert!(message.contains("in use"), "{message}");
    drop(lock);

    assert_eq!(
        std::fs::read_to_string(convos(&root).join(&id).join("meta.json")).unwrap(),
        before
    );
    assert!(!index(&root).contains_key("docs/back.md"));
}

#[test]
fn several_files_that_fit_are_kept_as_candidates_and_none_is_chosen() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    orphan(&root, &id, "docs/gone.md");
    for name in ["x", "y"] {
        std::fs::write(root.join(format!("ms/docs/{name}.md")), BODY).unwrap();
    }
    let client = rig.client();

    client.send(repair_line(A));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::SeveralMatches));
    assert!(message.contains("docs/x.md"), "{message}");
    let About::File {
        path,
        orphaned,
        mut candidates,
        ..
    } = files::about(&convos(&root), &id)
    else {
        panic!("not a file's")
    };
    candidates.sort();
    assert_eq!(path, "docs/gone.md");
    assert!(orphaned, "still an orphan");
    assert_eq!(candidates, ["docs/x.md", "docs/y.md"]);
    assert!(!index(&root).contains_key("docs/x.md"));
}

#[test]
fn a_search_that_hit_its_limits_before_looking_everywhere_says_so() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    orphan(&root, &id, "docs/gone.md");
    // more files of its size, none of its content, than a search reads
    std::fs::create_dir_all(root.join("ms/docs/many")).unwrap();
    for n in 0..230 {
        let text = format!("{n:0width$}", width = BODY.len());
        std::fs::write(root.join(format!("ms/docs/many/f{n}.md")), text).unwrap();
    }
    let client = rig.client();

    client.send(repair_line(A));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::SearchLimit));
    assert!(message.contains("limits"), "{message}");
}

#[test]
fn a_file_found_by_its_content_is_paired_again_and_noted_in_its_transcript() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    orphan(&root, &id, "docs/gone.md");
    transcript(&root, &id);
    std::fs::write(root.join("ms/docs/back.md"), BODY).unwrap();
    let client = rig.client();

    client.send(repair_line(A));
    assert_eq!(
        client.next(),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: A.into(),
            location: "ms".into(),
            path: "docs/back.md".into()
        }
    );
    assert!(matches!(
        files::about(&convos(&root), &id),
        About::File { ref path, orphaned: false, ref candidates, .. }
            if path == "docs/back.md" && candidates.is_empty()
    ));
    assert_eq!(index(&root)["docs/back.md"], A);
    assert_eq!(
        notices(&root, &id),
        ["The file moved: docs/gone.md to docs/back.md"]
    );

    // linked now: nothing more to repair
    client.send(repair_line(A));
    assert_eq!(refusal(client.next()).0, reason(RepairReason::NotAnOrphan));
}

#[test]
fn a_file_with_a_conversation_already_is_not_taken_for_an_orphans() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    orphan(&root, &id, "docs/gone.md");
    std::fs::write(root.join("ms/docs/back.md"), BODY).unwrap();
    conversation(
        &root,
        &format!("{B}-other"),
        &files::linked(&root.join("ms"), "docs/back.md"),
    );
    let client = rig.client();

    client.send(repair_line(A));
    assert_eq!(refusal(client.next()).0, reason(RepairReason::NoMatch));
    assert_eq!(index(&root)["docs/back.md"], B);
}

/// opening the view moves the conversation into its package
/// (`docs/a.md.agent`); a package's file is re-paired at the scan and on
/// Look Again, not followed live: the copy+remove leaves it lost at the next
/// scan, and a relink moves it beside the file
#[test]
fn a_file_copied_over_and_removed_under_an_open_view_is_found_at_the_next_scan() {
    let rig = files_rig(Duration::from_millis(20), Duration::from_millis(50));
    let root = rig.root.path().to_owned();
    std::fs::write(root.join("ms/docs/a.md"), BODY).unwrap();
    let id = format!("{A}-notes");
    conversation(&root, &id, &files::linked(&root.join("ms"), "docs/a.md"));
    transcript(&root, &id);
    let client = rig.client();
    // a start migrates a store only the first time (214230): an old-store
    // agent made since is moved into its package by the rescan
    client.send(json!({"type":"rescan","req":"r0","location":"ms"}));
    assert!(matches!(client.next(), Outbound::Rescanned { .. }));
    assert!(matches!(client.next(), Outbound::Conversations { .. }));
    let _view = rig.edit(&client, "docs/a.md");
    assert!(root.join("ms/docs/a.md.agent-test/agent.json").is_file());

    // an atomic save somewhere else, then the old one removed
    std::fs::copy(root.join("ms/docs/a.md"), root.join("ms/docs/moved.md")).unwrap();
    std::fs::remove_file(root.join("ms/docs/a.md")).unwrap();
    let other = rig.client();
    other.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert!(matches!(other.next(), Outbound::Rescanned { .. }));
    let Outbound::Conversations { items, .. } = other.next() else {
        panic!("not conversations")
    };
    let package = items.iter().find(|item| item.package.is_some()).unwrap();
    assert_eq!(package.package.as_deref(), Some("docs/a.md.agent-test"));
    assert!(package.lost);

    other.send(relink_line(A, "docs/moved.md", false));
    assert!(matches!(other.next(), Outbound::Relinked { ref path, .. } if path == "docs/moved.md"));
    assert!(root.join("ms/docs/moved.md.agent-test/agent.json").is_file());
    assert_eq!(index(&root).get("docs/moved.md").map(String::as_str), Some(A));
}

#[test]
fn a_save_records_the_files_hash_in_its_conversation() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    std::fs::write(root.join("ms/docs/a.md"), BODY).unwrap();
    let id = format!("{A}-notes");
    conversation(&root, &id, &files::linked(&root.join("ms"), "docs/a.md"));
    let client = rig.client();
    let (_, view) = rig.edit(&client, "docs/a.md");

    let sha = "c".repeat(64);
    view.says(json!({"type":"editor-saved","rev":2,"sha256":sha,"modified":"m","tag":"0"}));
    wait_for("the hash", || {
        matches!(
            files::about(&convos(&root), &id),
            About::File { hash: Some(ref hash), .. } if hash.value == sha
        )
    });
    let About::File { hash, .. } = files::about(&convos(&root), &id) else {
        panic!("not a file's")
    };
    assert_eq!(hash.unwrap().size, BODY.len() as u64);

    // a hash a search could not match on is not kept
    view.says(json!({"type":"editor-saved","rev":3,"sha256":"ab","modified":"m","tag":"1"}));
    client.settle();
    let About::File { hash, .. } = files::about(&convos(&root), &id) else {
        panic!("not a file's")
    };
    assert_eq!(hash.unwrap().value, sha);
}

/// a folder conversation `id` of `docs/api`, which holds three files, its
/// folder recorded
fn folder_of_api(root: &Path, id: &str) {
    let ms = root.join("ms");
    std::fs::create_dir_all(ms.join("docs/api")).unwrap();
    for name in ["a.md", "b.md", "c.md"] {
        std::fs::write(ms.join("docs/api").join(name), BODY).unwrap();
    }
    let dir = convos(root).join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"cwd":"docs/api"});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    assert!(files::record_cwd(&ms, &convos(root), id));
}

#[test]
fn a_folder_that_is_gone_is_proposed_by_its_names_and_relink_accepts_the_proposal() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{FOLDER}-folder");
    folder_of_api(&root, &id);
    transcript(&root, &id);
    let client = rig.client();

    // there: nothing to repair
    client.send(repair_line(FOLDER));
    assert_eq!(refusal(client.next()).0, reason(RepairReason::NotAnOrphan));

    // copied and removed: another folder with the names
    let ms = root.join("ms");
    std::fs::create_dir_all(ms.join("docs/v2")).unwrap();
    for name in ["a.md", "b.md", "c.md"] {
        std::fs::copy(
            ms.join("docs/api").join(name),
            ms.join("docs/v2").join(name),
        )
        .unwrap();
    }
    std::fs::remove_dir_all(ms.join("docs/api")).unwrap();
    client.send(repair_line(FOLDER));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::Proposed));
    assert!(message.contains("docs/v2"), "{message}");
    assert_eq!(files::cwd(&convos(&root), &id), "docs/api", "only a guess");
    assert_eq!(
        files::cwd_proposal(&convos(&root), &id).unwrap().path,
        "docs/v2"
    );

    // the front end's "Use": a relink with the directory
    client.send(relink_line(FOLDER, "docs/v2", false));
    assert_eq!(
        client.next(),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: FOLDER.into(),
            location: "ms".into(),
            path: "docs/v2".into()
        }
    );
    assert_eq!(files::cwd(&convos(&root), &id), "docs/v2");
    assert_eq!(files::cwd_proposal(&convos(&root), &id), None);
    assert_eq!(
        files::cwd_id(&convos(&root), &id).unwrap().children.len(),
        3
    );
    assert_eq!(
        notices(&root, &id),
        ["The folder moved: docs/api to docs/v2"]
    );
    assert!(matches!(files::about(&convos(&root), &id), About::Folder));
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_renamed_is_paired_at_once_by_its_identity() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{FOLDER}-folder");
    folder_of_api(&root, &id);
    let client = rig.client();
    std::fs::rename(root.join("ms/docs/api"), root.join("ms/docs/renamed")).unwrap();

    client.send(repair_line(FOLDER));
    assert_eq!(
        client.next(),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: FOLDER.into(),
            location: "ms".into(),
            path: "docs/renamed".into()
        }
    );
    assert_eq!(files::cwd(&convos(&root), &id), "docs/renamed");
    assert_eq!(files::cwd_proposal(&convos(&root), &id), None);
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_replaced_by_a_link_is_not_there_and_is_paired_where_it_went() {
    let root = tempfile::tempdir().unwrap();
    let id = format!("{FOLDER}-folder");
    folder_of_api(root.path(), &id);
    // moved while no harness ran, a link left in its place
    let docs = root.path().join("ms/docs");
    std::fs::rename(docs.join("api"), docs.join("real")).unwrap();
    std::os::unix::fs::symlink(docs.join("real"), docs.join("api")).unwrap();

    // the start's scan never takes the link for the folder: it follows the folder itself
    let rig = Rig::over(root, |_| {});
    let root = rig.root.path();
    wait_for("the pairing", || files::cwd(&convos(root), &id) != "docs/api");
    assert_eq!(files::cwd(&convos(root), &id), "docs/real");
}

#[test]
fn a_folder_nothing_fits_or_with_no_record_is_no_match_and_the_root_has_nothing_to_repair() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{FOLDER}-folder");
    folder_of_api(&root, &id);
    let bare = format!("{B}-bare");
    let dir = convos(&root).join(&bare);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"cwd":"docs/lost"});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    let rooted = format!("{A}-rooted");
    let dir = convos(&root).join(&rooted);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    let client = rig.client();
    std::fs::remove_dir_all(root.join("ms/docs/api")).unwrap();

    client.send(repair_line(FOLDER));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::NoMatch));
    assert!(message.contains("docs/api"), "{message}");
    assert_eq!(files::cwd_proposal(&convos(&root), &id), None);

    client.send(repair_line(B));
    let (given, message) = refusal(client.next());
    assert_eq!(given, reason(RepairReason::NoMatch));
    assert!(message.contains("no record"), "{message}");

    client.send(repair_line(A));
    assert_eq!(refusal(client.next()).0, reason(RepairReason::NotAnOrphan));
}

#[test]
fn a_folder_relink_is_refused_while_another_session_holds_the_conversation() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let id = format!("{FOLDER}-folder");
    folder_of_api(&root, &id);
    std::fs::create_dir_all(root.join("ms/docs/v2")).unwrap();
    let client = rig.client();
    let _lock = super::hold(&convos(&root).join(&id));

    client.send(relink_line(FOLDER, "docs/v2", false));
    let (given, _) = refusal(client.next());
    assert_eq!(given.as_deref(), Some("held-elsewhere"));
    assert_eq!(files::cwd(&convos(&root), &id), "docs/api");

    client.send(repair_line(FOLDER));
    assert_eq!(
        refusal(client.next()).0,
        reason(RepairReason::HeldElsewhere)
    );
}

#[test]
fn the_start_records_what_a_search_will_need_and_proposes_a_gone_folder() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("ms/docs")).unwrap();
    std::fs::write(root.path().join("ms/docs/a.md"), BODY).unwrap();
    let id = format!("{A}-notes");
    // as MICA wrote it before it kept a hash
    conversation(
        root.path(),
        &id,
        &About::File {
            path: "docs/a.md".into(),
            file_id: ident::id_of(&root.path().join("ms/docs/a.md")),
            orphaned: false,
            hash: None,
            candidates: Vec::new(),
        },
    );
    let folder = format!("{FOLDER}-folder");
    folder_of_api(root.path(), &folder);
    // moved while no harness ran: the names are left
    let ms = root.path().join("ms");
    std::fs::create_dir_all(ms.join("docs/v2")).unwrap();
    for name in ["a.md", "b.md", "c.md"] {
        std::fs::copy(
            ms.join("docs/api").join(name),
            ms.join("docs/v2").join(name),
        )
        .unwrap();
    }
    std::fs::remove_dir_all(ms.join("docs/api")).unwrap();

    let rig = Rig::over(root, |_| {});
    let root = rig.root.path();
    wait_for("the hash", || {
        matches!(
            files::about(&convos(root), &id),
            About::File { hash: Some(ref hash), .. } if hash.is_usable()
        )
    });
    wait_for("the proposal", || {
        files::cwd_proposal(&convos(root), &folder).is_some()
    });
    assert_eq!(
        files::cwd_proposal(&convos(root), &folder).unwrap().path,
        "docs/v2"
    );
    assert_eq!(files::cwd(&convos(root), &folder), "docs/api", "not moved");
}
