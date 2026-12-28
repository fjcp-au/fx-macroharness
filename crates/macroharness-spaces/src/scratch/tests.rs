//! The scratch macrospace on disk, over temporary folders: the list,
//! locating, the copy across volumes.

use super::*;
use std::fs;

/// a scratch macrospace with microspaces of these names
fn scratch_with(names: &[&str]) -> tempfile::TempDir {
    let scratch = tempfile::tempdir().unwrap();
    for name in names {
        fs::create_dir_all(scratch.path().join(name).join(".microspace/convos")).unwrap();
    }
    scratch
}

fn conversation(microspace: &Path, folder: &str, meta: Option<&str>) {
    let dir = microspace.join(".microspace/convos").join(folder);
    fs::create_dir_all(&dir).unwrap();
    if let Some(meta) = meta {
        // as the store reads it: with its format and version
        let mut meta: serde_json::Value = serde_json::from_str(meta).unwrap();
        meta["format"] = "mica-conversation-meta".into();
        meta["version"] = 2.into();
        fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    }
}

/// an agent package `<base>.agent` in `dir` (`.agent-test` in a test: the
/// sandbox refuses a write under a `*.agent`): a folder agent (named, or
/// not), or a file agent about the file `about`, with its conversation's
/// meta; its `conversation/` folder
pub(super) fn package(
    dir: &Path,
    base: &str,
    stamp: &str,
    name: Option<&str>,
    about: Option<&str>,
) -> PathBuf {
    let package = dir.join(format!(
        "{base}{}",
        microprotocol_util::locations::package_suffix()
    ));
    let conversation = package.join("conversation");
    fs::create_dir_all(&conversation).unwrap();
    let mut agent = microprotocol::packages::AgentJson::new(stamp);
    agent.name = name.map(str::to_string);
    agent.about = about.map(str::to_string);
    // written as microharness-convos writes it; its own writer takes its
    // pinned microprotocol's `AgentJson`, not this one
    let text = format!("{}\n", serde_json::to_string_pretty(&agent).unwrap());
    fs::write(microprotocol_util::locations::package_agent_json(&package), text).unwrap();
    let mut meta = serde_json::json!({
        "format": "mica-conversation-meta",
        "version": 2,
        "stamp": stamp,
    });
    if let Some(name) = name {
        meta["name"] = name.into();
    }
    fs::write(conversation.join("meta.json"), meta.to_string()).unwrap();
    conversation
}

/// `file`'s lock taken, as a live session holds it: kept until the file
/// returned is dropped
pub(super) fn hold(conversation: &Path) -> fs::File {
    let lock = fs::File::create(conversation.join("mica.lock")).unwrap();
    // SAFETY: flock on a descriptor this test owns
    use std::os::fd::AsRawFd;
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    lock
}

#[test]
fn the_list_is_every_scratch_microspace_oldest_first() {
    let scratch = scratch_with(&["2026-11-14-scratch-101500", "2026-11-13-ideas"]);
    fs::create_dir_all(scratch.path().join("plain")).unwrap();
    fs::create_dir_all(scratch.path().join(".macrospace")).unwrap();
    let real = scratch.path().canonicalize().unwrap();
    let items = items(scratch.path());
    let listed: Vec<(String, String, bool)> = items
        .iter()
        .map(|item| (item.location.clone(), item.name.clone(), item.scratch))
        .collect();
    assert_eq!(
        listed,
        [
            (
                real.join("2026-11-13-ideas").display().to_string(),
                "2026-11-13-ideas".to_owned(),
                true
            ),
            (
                real.join("2026-11-14-scratch-101500").display().to_string(),
                "2026-11-14-scratch-101500".to_owned(),
                true
            )
        ]
    );
    assert!(super::items(Path::new("/nonexistent/scratch")).is_empty());
}

#[test]
fn a_scratch_location_is_a_scratch_microspace_or_inside_one() {
    let scratch = scratch_with(&["a"]);
    fs::create_dir_all(scratch.path().join("a/docs")).unwrap();
    fs::create_dir_all(scratch.path().join("plain")).unwrap();
    let real = scratch.path().canonicalize().unwrap();
    let a = real.join("a");
    assert_eq!(microspace_of(scratch.path(), &a), Some(a.clone()));
    assert_eq!(
        microspace_of(scratch.path(), &scratch.path().join("a/docs/x.md")),
        Some(a.clone())
    );
    assert_eq!(microspace_of(scratch.path(), &real.join("plain")), None);
    assert_eq!(microspace_of(scratch.path(), &real), None);
    assert_eq!(microspace_of(scratch.path(), Path::new("a")), None);
}

/// no link is followed: a link to a scratch microspace, or a folder whose
/// `.microspace` is a link, is no scratch microspace
#[test]
fn a_linked_scratch_microspace_is_none() {
    use std::os::unix::fs::symlink;
    let scratch = scratch_with(&["a"]);
    let real = scratch.path().canonicalize().unwrap();
    symlink(real.join("a"), real.join("ln")).unwrap();
    fs::create_dir(real.join("fake")).unwrap();
    symlink(real.join("a/.microspace"), real.join("fake/.microspace")).unwrap();
    for name in ["ln", "ln/docs", "fake"] {
        let path = real.join(name);
        assert_eq!(microspace_of(scratch.path(), &path), None, "{name}");
    }
    let names: Vec<_> = items(scratch.path()).into_iter().map(|item| item.location).collect();
    assert_eq!(names, [real.join("a").display().to_string()]);
}

#[test]
fn a_copy_keeps_files_folders_and_links() {
    let from = tempfile::tempdir().unwrap();
    fs::create_dir_all(from.path().join("s/.microspace/convos/c")).unwrap();
    fs::write(from.path().join("s/.microspace/convos/c/meta.json"), "{}").unwrap();
    std::os::unix::fs::symlink("convos/c", from.path().join("s/.microspace/latest")).unwrap();
    let to = tempfile::tempdir().unwrap();
    copy_tree(&from.path().join("s"), &to.path().join("s")).unwrap();
    assert_eq!(
        fs::read_to_string(to.path().join("s/.microspace/convos/c/meta.json")).unwrap(),
        "{}"
    );
    assert_eq!(
        fs::read_link(to.path().join("s/.microspace/latest")).unwrap(),
        Path::new("convos/c")
    );
    // and a move within a volume renames it
    move_folder(&to.path().join("s"), &to.path().join("t")).unwrap();
    assert!(!to.path().join("s").exists());
    assert!(to.path().join("t/.microspace/convos/c").is_dir());
}

#[test]
fn the_trash_command_says_why_it_failed() {
    let mut trasher = CommandTrasher {
        program: "/usr/bin/false".into(),
    };
    let err = trasher.trash(Path::new("/nonexistent")).unwrap_err();
    assert!(err.contains("failed"), "{err}");
    let mut missing = CommandTrasher {
        program: "/nonexistent/trash".into(),
    };
    assert!(missing
        .trash(Path::new("/x"))
        .unwrap_err()
        .contains("can't run"));
}

#[test]
fn a_held_conversation_lock_is_found_and_never_broken() {
    let scratch = scratch_with(&["2026-11-14-held"]);
    let microspace = scratch.path().join("2026-11-14-held");
    conversation(&microspace, "2026-11-14-101500+1100-a", None);
    conversation(&microspace, "2026-11-14-111500+1100-b", None);
    conversation(&microspace, "z_archive", None);
    assert_eq!(held_conversation(&microspace), None, "no lock files");
    let lock = |folder: &str| {
        fs::File::create(
            microspace
                .join(".microspace/convos")
                .join(folder)
                .join("mica.lock"),
        )
        .unwrap()
    };
    let free = lock("2026-11-14-101500+1100-a");
    assert_eq!(
        held_conversation(&microspace),
        None,
        "a lock file nobody holds"
    );
    let held = lock("2026-11-14-111500+1100-b");
    // SAFETY: flock on a descriptor this test owns
    use std::os::fd::AsRawFd;
    assert_eq!(
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert_eq!(
        held_conversation(&microspace).as_deref(),
        Some("2026-11-14-111500+1100-b")
    );
    drop(free);
    drop(held);
    assert_eq!(held_conversation(&microspace), None, "released");
    assert_eq!(held_conversation(&scratch.path().join("none")), None);
}

#[test]
fn a_root_is_the_scratch_macrospace_when_their_real_paths_are_the_same() {
    let scratch = scratch_with(&["a"]);
    let other = tempfile::tempdir().unwrap();
    assert!(is_root(scratch.path(), scratch.path()));
    assert!(is_root(scratch.path(), &scratch.path().join("a/..")));
    assert!(!is_root(scratch.path(), other.path()));
    assert!(!is_root(scratch.path(), &scratch.path().join("a")));
    assert!(!is_root(Path::new("/nonexistent/scratch"), other.path()));
}

#[test]
fn an_agents_store_gives_the_held_one() {
    let scratch = scratch_with(&["s"]);
    let microspace = scratch.path().join("s");
    fs::rename(
        microspace.join(".microspace/convos"),
        microspace.join(".microspace/agents"),
    )
    .unwrap();
    let dir = microspace.join(".microspace/agents/2026-11-14-090000+1100-first-try");
    fs::create_dir_all(&dir).unwrap();
    assert_eq!(held_conversation(&microspace), None);
    let lock = fs::File::create(dir.join("mica.lock")).unwrap();
    // SAFETY: flock on a descriptor this test owns
    use std::os::fd::AsRawFd;
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert_eq!(
        held_conversation(&microspace).as_deref(),
        Some("2026-11-14-090000+1100-first-try")
    );
}

#[test]
fn a_held_package_agent_is_found() {
    let scratch = scratch_with(&["s"]);
    let microspace = scratch.path().join("s");
    let conversation = package(
        &microspace,
        "first-try",
        "2026-11-14-090000+1100",
        Some("First-try"),
        None,
    );
    assert_eq!(held_conversation(&microspace), None);
    let lock = hold(&conversation);
    assert_eq!(
        held_conversation(&microspace).as_deref(),
        Some("2026-11-14-090000+1100-first-try")
    );
    drop(lock);
    assert_eq!(held_conversation(&microspace), None, "released");
}

#[test]
fn the_one_scratch_microspace_is_made_once_and_refuses_a_taken_name() {
    let state = tempfile::tempdir().unwrap();
    let scratch = state.path().join("scratch");
    // a bad name makes nothing, not even the macrospace
    assert_eq!(open(&scratch, Some("!!!")).unwrap_err().0, Refusal::BadName);
    // by the agents' ASCII slug, not the folder slug that keeps 京都
    assert_eq!(
        open(&scratch, Some("京都")).unwrap_err().0,
        Refusal::BadName
    );
    assert!(!scratch.exists());

    let folder = open(&scratch, Some("Trip plans")).unwrap();
    assert_eq!(folder, scratch.join(FOLDER));
    assert!(scratch.join(".macrospace/config.toml").is_file());
    assert!(folder.join(".microspace/config.toml").is_file());
    assert!(folder.join(".microspace/AGENTS.md").is_file());
    assert!(folder.join("tmp").is_dir());

    // its own config kept; a missing file written again
    fs::write(folder.join(".microspace/config.toml"), "# mine").unwrap();
    fs::remove_file(folder.join(".microspace/AGENTS.md")).unwrap();
    conversation(&folder, "2026-11-14-101500+1100-trip-plans", None);
    assert_eq!(open(&scratch, None).unwrap(), folder);
    assert_eq!(open(&scratch, Some("  ")).unwrap(), folder);
    assert_eq!(
        fs::read_to_string(folder.join(".microspace/config.toml")).unwrap(),
        "# mine"
    );
    assert!(folder.join(".microspace/AGENTS.md").is_file());

    // a name an agent there has, by its slug, is refused
    let (reason, message) = open(&scratch, Some("Trip Plans!")).unwrap_err();
    assert_eq!(reason, Refusal::Exists);
    assert!(
        message.contains("2026-11-14-101500+1100-trip-plans"),
        "{message}"
    );
    assert_eq!(open(&scratch, Some("other")).unwrap(), folder);
}

#[test]
fn the_one_scratch_microspace_is_listed_last() {
    let scratch = scratch_with(&[FOLDER, "2026-11-13-ideas", "2026-11-14-scratch-101500"]);
    let real = scratch.path().canonicalize().unwrap();
    let rows: Vec<String> = items(scratch.path())
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert_eq!(rows, ["2026-11-13-ideas", "2026-11-14-scratch-101500", FOLDER]);
    assert_eq!(
        microspace_of(scratch.path(), &real.join(FOLDER).join("tmp")),
        Some(real.join(FOLDER))
    );
}

/// an empty note's file, its time put back past the grace
fn old_note(scratch: &Path, name: &str, text: &str) -> PathBuf {
    let notes = templates::notes_dir(scratch);
    fs::create_dir_all(&notes).unwrap();
    let file = notes.join(name);
    fs::write(&file, text).unwrap();
    let then = SystemTime::now() - NOTE_GRACE - Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(then)
        .unwrap();
    file
}

/// the note `name` has a conversation: the files index names it
fn talked_about(scratch: &Path, name: &str) {
    let microspace = scratch.join(FOLDER);
    let stamp = "2026-11-27-104512+1100";
    conversation(&microspace, &format!("{stamp}-note"), None);
    let convos = microspace.join(".microspace/convos");
    let mut index = microharness_convos::files::FilesIndex::default();
    index
        .files
        .insert(format!("notes/{name}"), stamp.to_owned());
    crate::files::save_index(&convos, &index).unwrap();
}

/// names `new_note` makes, for notes made by hand in a test
const A: &str = "2026-11-26-090000+1100.md";
const B: &str = "2026-11-26-090000+1100-2.md";
const C: &str = "2026-11-26-090001-0500.md";
const D: &str = "2026-11-26-090002+1100-10.md";

#[test]
fn only_the_names_new_note_makes_are_note_names() {
    for name in [A, B, C, D] {
        assert!(is_note_name(name), "{name}");
    }
    let made = new_note(tempfile::tempdir().unwrap().path()).unwrap();
    assert!(is_note_name(made.file_name().unwrap().to_str().unwrap()));
    for name in [
        ".gitkeep",
        "todo.md",
        "2026-11-26-090000+1100",
        "2026-11-26-090000+1100.txt",
        "2026-11-26-090000+1100-1.md",
        "2026-11-26-090000+1100-02.md",
        "2026-11-26-090000+1100-.md",
        "2026-11-26-090000+1100-x.md",
        "2026-11-26-090000+1100 later.md",
        "2026-11-26-0900001100.md",
        "2026_11-26-090000+1100.md",
        "2026-11-2a-090000+1100.md",
    ] {
        assert!(!is_note_name(name), "{name}");
    }
}

#[test]
fn an_empty_file_put_in_notes_by_hand_is_never_discarded() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    for name in [".gitkeep", "todo.md", "2026-11-26-090000+1100-1.md"] {
        let file = old_note(s, name, "");
        assert!(!discard_if_empty(s, &file) && file.exists(), "{name} kept");
    }
}

#[test]
fn notes_are_made_in_the_scratch_microspace_and_two_at_once_never_share_one() {
    let scratch = tempfile::tempdir().unwrap();
    let made: Vec<PathBuf> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..2)
            .map(|_| s.spawn(|| new_note(scratch.path()).unwrap()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_ne!(made[0], made[1]);
    for note in &made {
        assert!(is_note(scratch.path(), note));
        assert_eq!(fs::read_to_string(note).unwrap(), "");
    }
    let home = scratch.path().join(FOLDER);
    assert!(home.join(".microspace/config.toml").is_file());
    assert!(home.join(".microspace/AGENTS.md").is_file());
    assert!(home.join("tmp").is_dir());
    assert!(
        !is_note(scratch.path(), &home.join("a.md")),
        "not in notes/"
    );
}

#[test]
fn an_empty_note_with_no_conversation_is_discarded_and_any_other_kept() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let empty = old_note(s, A, "");
    let blank = old_note(s, B, " \n\t\n");
    let written = old_note(s, C, "# Trip\n");
    let talked = old_note(s, D, "");
    talked_about(s, D);
    let elsewhere = s.join(FOLDER).join(A);
    fs::write(&elsewhere, "").unwrap();
    assert!(discard_if_empty(s, &empty) && !empty.exists());
    assert!(
        discard_if_empty(s, &blank) && !blank.exists(),
        "whitespace only"
    );
    assert!(!discard_if_empty(s, &written) && written.exists());
    assert!(
        !discard_if_empty(s, &talked) && talked.exists(),
        "its conversation is linked"
    );
    assert!(
        !discard_if_empty(s, &elsewhere) && elsewhere.exists(),
        "not a note"
    );
    assert!(!discard_if_empty(s, &s.join(FOLDER).join("notes").join(A)));
}

#[test]
fn an_empty_note_with_an_inactive_agent_package_stays() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let note = old_note(s, A, "");
    let microspace = s.join(FOLDER);
    fs::create_dir_all(microspace.join(".microspace/convos")).unwrap();
    // MICA's package beside the note, no lock held: the agent is inactive
    package(
        &microspace.join("notes"),
        A,
        "2026-11-27-104512+1100",
        None,
        Some(A),
    );
    assert!(!discard_if_empty(s, &note) && note.exists(), "its editor closed");
    assert!(sweep_empty_notes(s, &[]).is_empty() && note.exists(), "the start's sweep");
}

#[test]
fn the_sweep_takes_empty_unopened_notes_but_not_young_open_or_written_ones() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let stale = old_note(s, A, "\n");
    let open = old_note(s, B, "");
    let written = old_note(s, C, "notes");
    let talked = old_note(s, D, "");
    talked_about(s, D);
    let by_hand = old_note(s, ".gitkeep", "");
    let young = new_note(s).unwrap();
    let gone = sweep_empty_notes(s, std::slice::from_ref(&open));
    assert_eq!(gone, std::slice::from_ref(&stale));
    assert!(!stale.exists());
    for kept in [&open, &written, &talked, &by_hand, &young] {
        assert!(kept.exists(), "{} kept", kept.display());
    }
    assert!(
        sweep_empty_notes(&s.join("none"), &[]).is_empty(),
        "no notes yet"
    );
}
