use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::*;

const A: &str = "2026-11-13-100000+1100";
const B: &str = "2026-11-13-120000+1100";

/// a conversation in `convos`, with `meta` as its `meta.json`
fn conversation(convos: &Path, id: &str, meta: Value) {
    fs::create_dir_all(convos.join(id)).unwrap();
    fs::write(convos.join(id).join("meta.json"), meta.to_string()).unwrap();
}

fn file(path: &str) -> Value {
    json!({"format":"mica-conversation-meta","version":2,"about":{"kind":"file","path":path}})
}

#[test]
fn the_index_is_read_or_made_again_from_the_abouts() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    // none, and no conversation: nothing written
    assert_eq!(load_index(convos), FilesIndex::default());
    assert!(!index_file(convos).exists());

    conversation(convos, &format!("{A}-notes"), file("docs/notes.md"));
    let made = load_index(convos);
    assert_eq!(
        made.files,
        BTreeMap::from([("docs/notes.md".into(), A.into())])
    );
    assert!(index_file(convos).exists(), "written once made");

    // as on disk, even when it differs from the abouts
    let mut kept = made.clone();
    kept.files.insert("other.md".into(), A.into());
    save_index(convos, &kept).unwrap();
    assert_eq!(load_index(convos), kept);

    // one naming a conversation that's gone, or that won't read: made again
    let mut gone = made.clone();
    gone.files.insert("x.md".into(), B.into());
    save_index(convos, &gone).unwrap();
    assert_eq!(load_index(convos), made);
    fs::write(index_file(convos), "format = 7").unwrap();
    assert_eq!(load_index(convos), made);
    assert_eq!(
        FilesIndex::parse(&fs::read_to_string(index_file(convos)).unwrap()).unwrap(),
        made
    );
}

#[test]
fn about_is_read_and_written_keeping_the_rest_of_meta() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    conversation(
        convos,
        A,
        json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-14T09:00:00+11:00"}),
    );
    assert_eq!(about(convos, A), About::Folder);
    assert_eq!(about(convos, "none"), About::Folder);
    assert_eq!(named(convos, A).as_deref(), Some(A));
    assert_eq!(named(convos, B), None);

    fs::write(dir.path().join("a.md"), "a").unwrap();
    let linked = linked(dir.path(), "a.md");
    write_about(convos, A, &linked).unwrap();
    assert_eq!(about(convos, A), linked);
    let meta: Value =
        serde_json::from_str(&fs::read_to_string(convos.join(A).join("meta.json")).unwrap())
            .unwrap();
    assert_eq!(meta["last-active"], "2026-11-14T09:00:00+11:00");
    assert_eq!(meta["version"], 2);

    orphan(convos, A).unwrap();
    let About::File {
        path,
        file_id,
        orphaned,
        ..
    } = about(convos, A)
    else {
        panic!("not a file's")
    };
    assert_eq!((path.as_str(), orphaned), ("a.md", true));
    assert!(file_id
        .unwrap()
        .same_file(&FileId::of(&dir.path().join("a.md")).unwrap()));

    // no such conversation: refused
    assert!(write_about(convos, B, &linked).is_err());
    // one whose meta won't read is refused, and left as it is
    fs::create_dir_all(convos.join(B)).unwrap();
    fs::write(convos.join(B).join("meta.json"), "[]").unwrap();
    assert!(write_about(convos, B, &linked).is_err());
    assert_eq!(
        fs::read_to_string(convos.join(B).join("meta.json")).unwrap(),
        "[]"
    );
    // one with no meta at all is given one
    fs::remove_file(convos.join(B).join("meta.json")).unwrap();
    write_about(convos, B, &linked).unwrap();
    assert_eq!(about(convos, B), linked);
    // a folder's has nothing to orphan
    orphan(convos, "none").unwrap();
}

#[test]
fn a_file_is_found_again_by_its_identity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("docs/deep")).unwrap();
    fs::create_dir_all(root.join(".hidden")).unwrap();
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("a.md"), "a").unwrap();
    let id = FileId::of(&root.join("a.md")).unwrap();
    fs::rename(root.join("a.md"), root.join("docs/deep/b.md")).unwrap();
    assert_eq!(search(root, &id, &[]), Some(root.join("docs/deep/b.md")));

    // never in a dot-folder, or an excluded one
    fs::rename(root.join("docs/deep/b.md"), root.join(".hidden/b.md")).unwrap();
    assert_eq!(search(root, &id, &[]), None);
    fs::rename(root.join(".hidden/b.md"), root.join("target/b.md")).unwrap();
    let exclude = [CString::new("target").unwrap()];
    assert_eq!(search(root, &id, &exclude), None);
    assert_eq!(search(root, &id, &[]), Some(root.join("target/b.md")));
    fs::remove_file(root.join("target/b.md")).unwrap();
    assert_eq!(search(root, &id, &[]), None);
}

const BODY: &str =
    "a file with enough in it to be worth searching for by its content, twice over\n";

fn folder_meta(cwd: &str) -> Value {
    json!({"format":"mica-conversation-meta","version":2,"cwd":cwd})
}

#[test]
fn every_meta_write_keeps_the_keys_it_doesnt_own() {
    // MICA's and miha's keys (`starred` among them) survive each of the
    // harness's writes: read, change its own keys, write the rest back
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path().join("convos");
    fs::create_dir_all(dir.path().join("docs")).unwrap();
    let theirs = json!({"starred":true,"name":"Reviewer","starter":"arch/coordinator",
                        "role":"review","last-human":"2026-11-26T08:00:00+11:00"});
    let mut meta = folder_meta(".");
    for (key, value) in theirs.as_object().unwrap() {
        meta[key] = value.clone();
    }
    conversation(&convos, A, meta);
    let kept = |after: &str| {
        let meta: Value =
            serde_json::from_str(&fs::read_to_string(convos.join(A).join("meta.json")).unwrap())
                .unwrap();
        for (key, value) in theirs.as_object().unwrap() {
            assert_eq!(&meta[key], value, "{key} after {after}");
        }
    };
    propose_cwd(&convos, A, "docs").unwrap();
    kept("propose_cwd");
    move_cwd(dir.path(), &convos, A, "docs").unwrap();
    kept("move_cwd");
    fs::remove_dir(dir.path().join("docs")).unwrap();
    move_cwd(dir.path(), &convos, A, ".").unwrap();
    record_cwd(dir.path(), &convos, A);
    kept("record_cwd");
    fs::write(dir.path().join("a.md"), "a").unwrap();
    write_about(&convos, A, &linked(dir.path(), "a.md")).unwrap();
    kept("write_about");
    orphan(&convos, A).unwrap();
    kept("orphan");
}

/// a conversation `id` in `convos` with `about` written
fn written(convos: &Path, id: &str, about: &About) {
    conversation(convos, id, file("x"));
    write_about(convos, id, about).unwrap();
}

#[test]
fn a_link_records_the_files_volume_and_hash_and_refresh_keeps_them_current() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ms");
    let convos = dir.path().join("convos");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    let About::File {
        file_id,
        hash,
        candidates,
        ..
    } = linked(&root, "a.md")
    else {
        panic!("not a file's")
    };
    assert_eq!(
        file_id.unwrap().volume.is_some(),
        cfg!(target_os = "macos"),
        "the volume, where there is one"
    );
    let hash = hash.unwrap();
    assert!(hash.is_usable() && hash.size == BODY.len() as u64);
    assert!(candidates.is_empty());

    // a link with neither: refresh adds them, once
    conversation(&convos, A, file("a.md"));
    assert!(refresh(&root, &convos, A));
    assert_eq!(about(&convos, A), linked(&root, "a.md"));
    assert!(!refresh(&root, &convos, A));

    // the content changed: the hash follows
    fs::write(root.join("a.md"), format!("{BODY}more\n")).unwrap();
    assert!(refresh(&root, &convos, A));
    let About::File { hash: now, .. } = about(&convos, A) else {
        panic!("not a file's")
    };
    assert_eq!(now.unwrap().size, BODY.len() as u64 + 5);

    // a missing file, an orphan, a folder's: left alone
    fs::remove_file(root.join("a.md")).unwrap();
    assert!(!refresh(&root, &convos, A));
    orphan(&convos, A).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    assert!(!refresh(&root, &convos, A));
    conversation(&convos, B, folder_meta("docs"));
    assert!(!refresh(&root, &convos, B));
}

#[test]
fn an_editors_hash_is_recorded_when_it_can_be_searched_on() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ms");
    let convos = dir.path().join("convos");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    written(&convos, A, &linked(&root, "a.md"));

    let fresh = FileHash::sha256("a".repeat(64), 10, "2026-11-19T07:00:00+11:00");
    assert!(record_hash(&convos, A, fresh.clone()));
    assert!(!record_hash(&convos, A, fresh.clone()), "no change");
    let About::File { hash, .. } = about(&convos, A) else {
        panic!("not a file's")
    };
    assert_eq!(hash, Some(fresh.clone()));

    assert!(!record_hash(&convos, A, FileHash::sha256("ab", 2, "m")));
    orphan(&convos, A).unwrap();
    assert!(!record_hash(
        &convos,
        A,
        FileHash::sha256("b".repeat(64), 1, "m")
    ));
    assert!(!record_hash(&convos, B, fresh), "no such conversation");
}

#[test]
fn an_orphan_keeps_its_hash_and_at_most_so_many_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ms");
    let convos = dir.path().join("convos");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    written(&convos, A, &linked(&root, "a.md"));
    let many: Vec<String> = (0..9).map(|n| format!("c{n}.md")).collect();
    orphan_with(&convos, A, many.clone()).unwrap();
    let About::File {
        orphaned,
        hash,
        candidates,
        ..
    } = about(&convos, A)
    else {
        panic!("not a file's")
    };
    assert!(orphaned && hash.is_some());
    assert_eq!(
        candidates,
        many[..microprotocol::file_session::MAX_CANDIDATES]
    );

    // orphaned with none, the candidates go
    orphan(&convos, A).unwrap();
    let About::File { candidates, .. } = about(&convos, A) else {
        panic!("not a file's")
    };
    assert!(candidates.is_empty());
}

#[test]
fn a_folders_identity_is_recorded_below_the_root_and_a_proposal_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ms");
    let convos = dir.path().join("convos");
    fs::create_dir_all(root.join("docs/api")).unwrap();
    fs::write(root.join("docs/api/a.md"), "x").unwrap();
    fs::write(root.join("docs/api/b.md"), "x").unwrap();
    conversation(&convos, A, folder_meta("docs/api"));
    assert_eq!(cwd(&convos, A), "docs/api");
    assert_eq!(cwd_id(&convos, A), None);

    assert!(record_cwd(&root, &convos, A));
    let record = cwd_id(&convos, A).unwrap();
    assert_eq!(record.children, ["a.md", "b.md"]);
    assert_eq!(
        record.dir_id.volume.is_some(),
        cfg!(target_os = "macos"),
        "with its volume"
    );
    assert!(!record_cwd(&root, &convos, A), "nothing changed");

    // a new file in it: the names follow
    fs::write(root.join("docs/api/c.md"), "x").unwrap();
    assert!(record_cwd(&root, &convos, A));
    assert_eq!(cwd_id(&convos, A).unwrap().children.len(), 3);

    // a proposal is dropped once the folder is there
    propose_cwd(&convos, A, "elsewhere").unwrap();
    assert_eq!(cwd_proposal(&convos, A).unwrap().path, "elsewhere");
    assert!(record_cwd(&root, &convos, A));
    assert_eq!(cwd_proposal(&convos, A), None);

    // a folder that is gone is not recorded over the old record
    fs::remove_dir_all(root.join("docs/api")).unwrap();
    assert!(!record_cwd(&root, &convos, A));
    assert_eq!(cwd_id(&convos, A).unwrap().children.len(), 3);

    // the root's conversation has none
    conversation(
        &convos,
        B,
        json!({"format":"mica-conversation-meta","version":2}),
    );
    assert_eq!(cwd(&convos, B), ".");
    assert!(!record_cwd(&root, &convos, B));
    assert_eq!(cwd_id(&convos, B), None);
}

#[test]
fn a_folder_conversation_is_moved_to_a_working_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ms");
    let convos = dir.path().join("convos");
    fs::create_dir_all(root.join("ref/api")).unwrap();
    fs::write(root.join("ref/api/a.md"), "x").unwrap();
    conversation(&convos, A, folder_meta("docs/api"));
    propose_cwd(&convos, A, "ref/api").unwrap();

    move_cwd(&root, &convos, A, "ref/api").unwrap();
    assert_eq!(cwd(&convos, A), "ref/api");
    assert_eq!(cwd_proposal(&convos, A), None);
    assert_eq!(cwd_id(&convos, A).unwrap().children, ["a.md"]);

    // to the root: no cwd, and no record
    move_cwd(&root, &convos, A, ".").unwrap();
    assert_eq!(cwd(&convos, A), ".");
    assert_eq!(cwd_id(&convos, A), None);

    // a meta that won't read is refused
    fs::create_dir_all(convos.join(B)).unwrap();
    fs::write(convos.join(B).join("meta.json"), "[").unwrap();
    assert!(move_cwd(&root, &convos, B, "ref/api").is_err());
    assert!(propose_cwd(&convos, B, "ref/api").is_err());
}

#[test]
fn a_note_is_one_line_in_the_harnesss_voice_in_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    conversation(convos, A, file("a.md"));
    // no transcript yet: nothing to add to
    assert!(note(convos, A, "The file moved: a.md to b.md").is_err());

    let now = LocalTime::at(std::time::SystemTime::now());
    segment::Writer::create(&convos.join(A), &now).unwrap();
    note(convos, A, "The file moved: a.md to b.md").unwrap();
    note(convos, A, "and again").unwrap();
    let loaded = segment::load(&convos.join(A)).unwrap();
    let first = &loaded.entries[0];
    let last = loaded.entries.last().unwrap();
    assert_eq!(first.kind(), "notice");
    assert_eq!(first.str_field("text"), "The file moved: a.md to b.md");
    assert_eq!(last.str_field("text"), "and again");
    assert_eq!(last.str_field("voice"), "harness");
    assert_eq!(first.seq(), Some(1));
    assert_eq!(last.seq(), Some(2));
}

#[test]
fn the_same_content_with_another_time_is_not_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ms");
    let convos = dir.path().join("convos");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    written(&convos, A, &linked(&root, "a.md"));
    let About::File {
        hash: Some(kept), ..
    } = about(&convos, A)
    else {
        panic!("no hash kept")
    };

    // a save that changed nothing, with a newer time on it
    let touched = FileHash::sha256(kept.value.clone(), kept.size, "2030-01-01T00:00:00+11:00");
    assert!(!record_hash(&convos, A, touched));
    // a new time on the file itself (a touch) is no change either
    let file = fs::File::options()
        .write(true)
        .open(root.join("a.md"))
        .unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
        .unwrap();
    assert!(!refresh(&root, &convos, A));
    let About::File { hash, .. } = about(&convos, A) else {
        panic!("not a file's")
    };
    assert_eq!(hash, Some(kept));

    // other content is a change, and is written
    fs::write(root.join("a.md"), format!("{BODY}and more\n")).unwrap();
    assert!(refresh(&root, &convos, A));
}

#[test]
fn the_index_and_abouts_are_kept_in_whichever_store_the_microspace_has() {
    for layout in ["convos", "agents"] {
        let dir = tempfile::tempdir().unwrap();
        let convos = dir.path().join(".microspace").join(layout);
        conversation(&convos, &format!("{A}-notes"), file("docs/notes.md"));
        assert_eq!(crate::conversations::directory(dir.path()), convos);
        let found = crate::conversations::directory(dir.path());
        let made = load_index(&found);
        assert_eq!(made.files.len(), 1, "{layout}");
        assert!(index_file(&found).starts_with(&convos), "{layout}");
        assert_eq!(
            about(&found, &format!("{A}-notes")),
            About::File {
                path: "docs/notes.md".into(),
                file_id: None,
                orphaned: false,
                hash: None,
                candidates: Vec::new(),
            },
            "{layout}"
        );
    }
}

/// an index of `docs/a.md` and `docs/b.md`, written in `convos`
fn two_files(convos: &Path) {
    conversation(convos, &format!("{A}-notes"), file("docs/a.md"));
    conversation(convos, &format!("{B}-more"), file("docs/b.md"));
    let mut index = load_index(convos);
    index.files.insert("docs/a.md".into(), A.into());
    index.files.insert("docs/b.md".into(), B.into());
    save_index(convos, &index).unwrap();
}

/// the kind the index's `[kinds]` records for a file it holds, as an older
/// harness wrote it; a value that isn't a kind is none
fn kind_of(convos: &Path, path: &str) -> Option<View> {
    let table: Table = fs::read_to_string(index_file(convos)).ok()?.parse().ok()?;
    table.get("files")?.as_table()?.get(path)?;
    match table.get(KINDS)?.as_table()?.get(path)?.as_str()? {
        "editor" => Some(View::Editor),
        "viewer" => Some(View::Viewer),
        _ => None,
    }
}

/// record `kind` for a file the index holds, as an older harness did,
/// under the index's lock; a file the index lacks gets none
fn record_kind(convos: &Path, path: &str, kind: View) -> io::Result<()> {
    locked(convos, || {
        let text = fs::read_to_string(index_file(convos))?;
        let mut table: Table = text.parse().map_err(io::Error::other)?;
        let held = table
            .get("files")
            .and_then(toml::Value::as_table)
            .is_some_and(|files| files.contains_key(path));
        if !held {
            return Ok(());
        }
        let name = match kind {
            View::Editor => "editor",
            View::Viewer => "viewer",
        };
        let kinds = table
            .entry(KINDS)
            .or_insert_with(|| toml::Value::Table(Table::new()));
        if let Some(kinds) = kinds.as_table_mut() {
            kinds.insert(path.into(), toml::Value::String(name.into()));
        }
        write_table(convos, &table)
    })
}

#[test]
fn saving_the_index_keeps_the_kinds_of_the_files_it_still_holds() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    two_files(convos);
    record_kind(convos, "docs/a.md", View::Viewer).unwrap();
    record_kind(convos, "docs/b.md", View::Editor).unwrap();

    let mut index = load_index(convos);
    index.files.remove("docs/b.md");
    save_index(convos, &index).unwrap();
    assert_eq!(kind_of(convos, "docs/a.md"), Some(View::Viewer));
    assert_eq!(kind_of(convos, "docs/b.md"), None);
    // and the dropped one's kind is gone, not hidden
    index.files.insert("docs/b.md".into(), B.into());
    save_index(convos, &index).unwrap();
    assert_eq!(kind_of(convos, "docs/b.md"), None);
}

#[test]
fn a_kind_moves_with_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    two_files(convos);
    record_kind(convos, "docs/a.md", View::Viewer).unwrap();

    update_index(convos, |edit| {
        edit.move_kind("docs/a.md", "docs/z.md");
        edit.index.files.remove("docs/a.md");
        edit.index.files.insert("docs/z.md".into(), A.into());
    });
    assert_eq!(kind_of(convos, "docs/z.md"), Some(View::Viewer));
    assert_eq!(kind_of(convos, "docs/a.md"), None);
    // moving one that has none changes nothing
    update_index(convos, |edit| {
        edit.move_kind("docs/b.md", "docs/y.md");
        edit.index.files.remove("docs/b.md");
        edit.index.files.insert("docs/y.md".into(), B.into());
    });
    assert_eq!(kind_of(convos, "docs/y.md"), None);
}

#[test]
fn an_unreadable_kind_is_no_kind() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    two_files(convos);
    let text = fs::read_to_string(index_file(convos)).unwrap();
    fs::write(
        index_file(convos),
        format!("{text}\n[kinds]\n\"docs/a.md\" = \"hologram\"\n\"docs/b.md\" = 7\n"),
    )
    .unwrap();
    assert_eq!(kind_of(convos, "docs/a.md"), None);
    assert_eq!(kind_of(convos, "docs/b.md"), None);
}

#[test]
fn a_file_with_no_kind_is_an_editor_when_it_is_text_and_a_viewer_when_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    fs::write(path("a.md"), "# héllo\n").unwrap();
    assert_eq!(default_kind(&path("a.md")), View::Editor);
    fs::write(path("empty"), "").unwrap();
    assert_eq!(default_kind(&path("empty")), View::Editor);
    fs::write(path("p.bin"), [b'a', 0, b'b']).unwrap();
    assert_eq!(default_kind(&path("p.bin")), View::Viewer);
    fs::write(path("latin"), [b'a', 0xe9, b'b']).unwrap();
    assert_eq!(default_kind(&path("latin")), View::Viewer);
    assert_eq!(default_kind(&path("missing")), View::Viewer);
    // a character cut by the end of what is read is no fault
    let mut long = "a".repeat(8191).into_bytes();
    long.extend("é".as_bytes());
    fs::write(path("long"), &long).unwrap();
    assert_eq!(default_kind(&path("long")), View::Editor);
}

#[test]
fn writers_at_once_all_succeed_and_the_file_is_one_writers_whole_text() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("files.toml");
    let texts: Vec<String> = (0..8)
        .map(|writer| format!("writer = {writer}\n").repeat(2000))
        .collect();
    std::thread::scope(|scope| {
        for text in &texts {
            let target = &target;
            scope.spawn(move || {
                for _ in 0..50 {
                    write_whole(target, text).expect("a write fails only on a shared temp name");
                }
            });
        }
    });
    let left = fs::read_to_string(&target).unwrap();
    assert!(texts.contains(&left), "one writer's whole text");
    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["files.toml"], "no temp file is left behind");
}

#[test]
fn an_update_moves_a_kind_with_its_file_and_a_discarded_one_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    two_files(convos);
    record_kind(convos, "docs/a.md", View::Viewer).unwrap();

    let answer = update_index(convos, |edit| {
        edit.move_kind("docs/a.md", "docs/z.md");
        edit.index.files.remove("docs/a.md");
        edit.index.files.insert("docs/z.md".into(), A.into());
        7
    });
    assert_eq!(answer, 7);
    assert_eq!(kind_of(convos, "docs/z.md"), Some(View::Viewer));
    assert_eq!(kind_of(convos, "docs/a.md"), None);

    let before = fs::read_to_string(index_file(convos)).unwrap();
    update_index(convos, |edit| {
        edit.index.files.clear();
        edit.discard();
    });
    assert_eq!(fs::read_to_string(index_file(convos)).unwrap(), before);
}

#[test]
fn updates_and_kinds_at_once_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    let stamps: Vec<String> = (0..8)
        .map(|writer| format!("2026-11-13-1000{writer:02}+1100"))
        .collect();
    for stamp in &stamps {
        conversation(
            convos,
            &format!("{stamp}-c"),
            json!({"format":"mica-conversation-meta","version":2}),
        );
    }
    std::thread::scope(|scope| {
        for (writer, stamp) in stamps.iter().enumerate() {
            scope.spawn(move || {
                for round in 0..20 {
                    let path = format!("w{writer}/{round}.md");
                    update_index(convos, |edit| {
                        edit.index.files.insert(path.clone(), stamp.clone());
                    });
                    record_kind(convos, &path, View::Viewer).unwrap();
                }
            });
        }
    });
    let index = load_index(convos);
    assert_eq!(index.files.len(), 8 * 20, "every writer's every path");
    for path in index.files.keys() {
        assert_eq!(kind_of(convos, path), Some(View::Viewer), "{path}'s kind");
    }
}

#[test]
fn a_link_checks_the_path_again_and_writes_nothing_when_another_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let convos = &dir.path().join("convos");
    let ms = dir.path();
    two_files(convos);
    const C: &str = "2026-11-13-140000+1100";
    let other = format!("{C}-other");
    conversation(convos, &other, file("docs/old.md"));
    let mut index = load_index(convos);
    index.files.insert("docs/old.md".into(), C.into());
    save_index(convos, &index).unwrap();
    record_kind(convos, "docs/old.md", View::Viewer).unwrap();
    let on_disk = || {
        (
            fs::read_to_string(index_file(convos)).unwrap(),
            fs::read_to_string(convos.join(&other).join("meta.json")).unwrap(),
        )
    };
    let before = on_disk();

    // docs/a.md is A's: taken, and nothing written
    assert!(!link_file(convos, ms, &other, "docs/a.md", None).unwrap());
    assert_eq!(on_disk(), before);

    // the one a replace orphans may have it: linked, alone on it, kind moved
    assert!(link_file(convos, ms, &other, "docs/a.md", Some(A)).unwrap());
    let index = load_index(convos);
    assert_eq!(index.files.get("docs/a.md").map(String::as_str), Some(C));
    assert!(!index.files.contains_key("docs/old.md"));
    assert_eq!(kind_of(convos, "docs/a.md"), Some(View::Viewer));
    assert!(matches!(
        about(convos, &other),
        About::File { ref path, .. } if path == "docs/a.md"
    ));
}

#[test]
fn links_at_once_to_one_free_file_leave_exactly_one_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let convos = &dir.path().join("convos");
    let ms = dir.path();
    let ids: Vec<String> = (0..8)
        .map(|n| format!("2026-11-13-1100{n:02}+1100-c"))
        .collect();
    for id in &ids {
        conversation(convos, id, file(&format!("docs/{id}.md")));
    }
    let won: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| scope.spawn(move || link_file(convos, ms, id, "docs/free.md", None).unwrap()))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    assert_eq!(won.iter().filter(|won| **won).count(), 1, "one winner");
    let winner = &ids[won.iter().position(|won| *won).unwrap()];
    assert_eq!(
        load_index(convos)
            .files
            .get("docs/free.md")
            .map(String::as_str),
        Some(conversations::stamp(winner))
    );
    let linked: Vec<&String> = ids
        .iter()
        .filter(|id| matches!(about(convos, id), About::File { ref path, .. } if path == "docs/free.md"))
        .collect();
    assert_eq!(linked, [winner], "only the winner's about names it");
}

#[test]
fn a_write_removes_the_temp_files_a_crash_left_but_not_a_live_writers() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("files.toml");
    let stale = dir.path().join("files.toml.1234-0.tmp");
    let fresh = dir.path().join("files.toml.5678-0.tmp");
    let other = dir.path().join("other.toml.1234-0.tmp");
    for path in [&stale, &fresh, &other] {
        fs::write(path, "x").unwrap();
    }
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    for path in [&stale, &other] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
    }
    write_whole(&target, "text").unwrap();
    assert!(!stale.exists(), "a crash's leftover goes");
    assert!(fresh.exists(), "a live writer's is left alone");
    assert!(other.exists(), "another file's is not touched");
    assert_eq!(fs::read_to_string(&target).unwrap(), "text");
}

/// a file agent's package at `rel` (`<file>.agent`) under the microspace
/// `root`, its file not there
fn file_package(root: &Path, rel: &str, stamp: &str) -> PathBuf {
    let package = root.join(rel);
    let file = rel.rsplit('/').next().unwrap().trim_end_matches(".agent-test");
    fs::create_dir_all(package.join("conversation")).unwrap();
    fs::write(
        package.join("agent.json"),
        json!({"format":"fx-agent","version":1,"stamp":stamp,"about":file}).to_string(),
    )
    .unwrap();
    fs::write(
        package.join("conversation/meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-13T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
    package
}

/// a microspace with packages alone, and its store
fn package_space() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".microspace/agents")).unwrap();
    let convos = crate::conversations::directory(dir.path());
    (dir, convos)
}

#[test]
fn a_lost_file_agents_package_moves_beside_the_file_it_is_reattached_to() {
    let (dir, convos) = package_space();
    let root = dir.path();
    file_package(root, "docs/gone.md.agent-test", A);
    fs::create_dir_all(root.join("notes")).unwrap();
    fs::write(root.join("notes/found.md"), "found").unwrap();
    let id = named(&convos, A).expect("the package");
    assert_eq!(id, "docs/gone.md.agent-test");
    // a package id is written to now
    write_about(&convos, &id, &linked(root, "notes/found.md")).unwrap();
    let moved = root.join("notes/found.md.agent-test");
    assert!(moved.is_dir());
    assert!(!root.join("docs/gone.md.agent-test").exists());
    let agent = read_agent_json(&moved).unwrap();
    assert_eq!((agent.stamp.as_str(), agent.about.as_deref()), (A, Some("found.md")));
    let id = named(&convos, A).unwrap();
    assert_eq!(id, "notes/found.md.agent-test");
    assert!(
        matches!(about(&convos, &id), About::File { ref path, orphaned: false, .. } if path == "notes/found.md")
    );
    assert_eq!(load_index(&convos).files.get("notes/found.md").map(String::as_str), Some(A));
}

#[test]
fn a_package_is_never_reattached_over_another_agent_nor_where_none_may_live() {
    let (dir, convos) = package_space();
    let root = dir.path();
    let lost = file_package(root, "docs/gone.md.agent-test", A);
    file_package(root, "taken.md.agent-test", B);
    fs::write(root.join("taken.md"), "taken").unwrap();
    let kind = |path: &str| attach_package(&convos, root, &lost, path).unwrap_err().kind();
    assert_eq!(kind("taken.md"), io::ErrorKind::AlreadyExists);
    fs::create_dir_all(root.join("tmp")).unwrap();
    fs::write(root.join("tmp/scratch.md"), "scratch").unwrap();
    assert_eq!(kind("tmp/scratch.md"), io::ErrorKind::InvalidInput);
    fs::write(root.join("free.md"), "free").unwrap();
    let lock = match microharness_convos::Lock::acquire(&lost.join("conversation")).unwrap() {
        microharness_convos::Acquired::Held(lock) => lock,
        microharness_convos::Acquired::Busy => panic!("busy"),
    };
    assert_eq!(kind("free.md"), io::ErrorKind::ResourceBusy);
    drop(lock);
    // nothing moved, nothing renamed
    assert_eq!(read_agent_json(&lost).unwrap().about.as_deref(), Some("gone.md"));
    assert!(root.join("taken.md.agent-test").is_dir());
}

#[test]
fn a_merged_index_saved_back_never_puts_a_package_in_files_toml() {
    let (dir, convos) = package_space();
    let root = dir.path();
    file_package(root, "taken.md.agent-test", B);
    fs::write(root.join("taken.md"), "taken").unwrap();
    let merged = load_index(&convos);
    assert_eq!(merged.files.get("taken.md").map(String::as_str), Some(B));
    save_index(&convos, &merged).unwrap();
    let on_disk = fs::read_to_string(index_file(&convos)).unwrap_or_default();
    assert!(!on_disk.contains(B), "{on_disk}");
    // and the merged view still has it
    assert_eq!(load_index(&convos).files.get("taken.md").map(String::as_str), Some(B));
}

#[test]
fn a_write_removes_a_crashs_new_style_stage_too() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("files.toml");
    let stale = dir.path().join(".files.toml.0123456789abcdef.tmp");
    fs::write(&stale, "x").unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    fs::File::options().write(true).open(&stale).unwrap().set_modified(long_ago).unwrap();
    write_whole(&target, "text").unwrap();
    assert!(!stale.exists());
}

/// links an agent planted, at every name the old stage could take (this
/// harness's pid, the first counts), and at the file itself: the write goes
/// through none of them, and leaves no stage behind
#[test]
fn a_write_never_follows_a_planted_link() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim");
    fs::write(&victim, "The human's").unwrap();
    let folder = dir.path().join("convos");
    fs::create_dir(&folder).unwrap();
    let target = folder.join("files.toml");
    for n in 0..64 {
        let name = format!("files.toml.{}-{n}.tmp", std::process::id());
        symlink(&victim, folder.join(name)).unwrap();
    }
    symlink(&victim, &target).unwrap();
    write_whole(&target, "text").unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "The human's", "nothing written through a link");
    let meta = fs::symlink_metadata(&target).unwrap();
    assert!(meta.file_type().is_file(), "the link at the file is replaced, not followed");
    assert_eq!(fs::read_to_string(&target).unwrap(), "text");
    let stages = fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".files.toml."))
        .count();
    assert_eq!(stages, 0, "the stage is renamed in");
}

#[test]
fn a_write_refuses_a_linked_folder() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let linked = dir.path().join("linked");
    symlink(&real, &linked).unwrap();
    assert!(write_whole(&linked.join("files.toml"), "text").is_err());
    assert!(!real.join("files.toml").exists());
}

#[test]
fn stage_names_are_hidden_and_unpredictable() {
    let a = stage_name(OsStr::new("files.toml"));
    let b = stage_name(OsStr::new("files.toml"));
    assert_ne!(a, b);
    let a = a.to_string_lossy();
    assert!(a.starts_with(".files.toml.") && a.ends_with(".tmp"), "{a}");
    assert_eq!(a.len(), ".files.toml.".len() + 16 + ".tmp".len(), "{a}");
}
