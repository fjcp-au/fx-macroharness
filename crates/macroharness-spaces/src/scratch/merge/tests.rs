//! The older scratch folders merged into `scratch/`, over temporary folders:
//! what moves and what stays, a name taken, a held agent, a source gone.

use super::*;
use crate::scratch::tests::{hold, package};
use std::fs;

/// a trasher that records each folder, then removes it (or, `fail`, refuses)
#[derive(Default)]
struct Bin {
    trashed: Vec<PathBuf>,
    fail: bool,
}

impl Trasher for Bin {
    fn trash(&mut self, path: &Path) -> Result<(), String> {
        self.trashed.push(path.to_path_buf());
        if self.fail {
            return Err("the Bin is shut".into());
        }
        fs::remove_dir_all(path).map_err(|err| err.to_string())
    }
}

const STAMP: &str = "2026-11-20-193326+0800";
const OTHER: &str = "2026-11-22-202618+0800";

/// an older folder as MICA left one: its `.microspace/` (its old store moved
/// into packages), a `tmp/` and dot-files
fn older(scratch: &Path, name: &str) -> PathBuf {
    let folder = scratch.join(name);
    fs::create_dir_all(folder.join(".microspace/agents")).unwrap();
    fs::write(folder.join(".microspace/agents/MOVED"), "").unwrap();
    fs::write(folder.join(".microspace/config.toml"), "").unwrap();
    fs::create_dir_all(folder.join("tmp/x")).unwrap();
    fs::write(folder.join(".DS_Store"), "").unwrap();
    fs::write(folder.join(".hidden"), "").unwrap();
    folder
}

fn suffixed(base: &str) -> String {
    format!("{base}{}", locations::package_suffix())
}

/// a package's typed name: in its `agent.json`, and in its meta
fn typed_name(package: &Path) -> (Option<String>, Option<String>) {
    let agent = read_agent_json(package).unwrap();
    let meta = Meta::read(&locations::package_conversation(package));
    (agent.name, meta.name)
}

#[test]
fn nothing_older_makes_nothing() {
    let scratch = tempfile::tempdir().unwrap();
    let mut bin = Bin::default();
    assert!(merge_older(scratch.path(), &mut bin).is_empty());
    assert!(!scratch.path().join(FOLDER).exists(), "scratch/ not made");
    assert!(merge_older(&scratch.path().join("none"), &mut bin).is_empty());
}

#[test]
fn an_older_folder_is_emptied_into_scratch_and_put_in_the_bin() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let folder = older(s, "2026-11-20-scratch-193326");
    package(&folder, "fx-agents-help", STAMP, Some("Fx-agents-help"), None);
    fs::write(folder.join("bug.md"), "a bug").unwrap();
    fs::create_dir_all(folder.join("notes")).unwrap();
    fs::write(folder.join("notes/idea.md"), "an idea").unwrap();
    fs::write(folder.join("notes/.hidden"), "").unwrap();
    let mut bin = Bin::default();
    let merged = merge_older(s, &mut bin);
    let into = s.join(FOLDER);
    assert_eq!(
        merged,
        vec![Merge {
            folder: folder.clone(),
            outcome: Outcome::Merged(Moved {
                count: 3,
                ..Moved::default()
            }),
        }]
    );
    assert!(merged[0].changed());
    assert!(merged[0].to_string().contains("in the Bin"));
    assert_eq!(bin.trashed, vec![folder.clone()]);
    assert!(!folder.exists());
    let moved = into.join(suffixed("fx-agents-help"));
    assert_eq!(
        typed_name(&moved),
        (Some("Fx-agents-help".into()), Some("Fx-agents-help".into())),
        "its name and meta intact"
    );
    assert_eq!(fs::read_to_string(into.join("bug.md")).unwrap(), "a bug");
    assert_eq!(
        fs::read_to_string(into.join("notes/idea.md")).unwrap(),
        "an idea"
    );
    for left in [".DS_Store", ".hidden", "tmp/x", "notes/.hidden"] {
        assert!(!into.join(left).exists(), "{left} not moved");
    }
    assert_eq!(held_conversation(&into), None, "found there, and free");
    assert!(
        merge_older(s, &mut bin).is_empty(),
        "done once: the next start finds nothing"
    );
}

#[test]
fn a_name_taken_moves_as_dash_2_and_a_typed_name_taken_is_cleared() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let into = templates::ensure_microspace(s).unwrap();
    package(&into, "fx-agents-help", OTHER, Some("Fx-agents-help"), None);
    fs::write(into.join("bug.md"), "theirs").unwrap();
    fs::write(into.join("idea.md"), "theirs").unwrap();
    fs::create_dir_all(into.join(ARCHIVE_DIR)).unwrap();
    package(&into.join(ARCHIVE_DIR), "old", OTHER, Some("old"), None);

    let folder = older(s, "2026-11-20-scratch-193326");
    // the same package name, and the same typed name by its slug
    package(&folder, "fx-agents-help", STAMP, Some("fx-agents-HELP"), None);
    // another package name, the same typed name
    package(
        &folder,
        "helper",
        "2026-11-20-200000+0800",
        Some("Fx-agents-help"),
        None,
    );
    // a name of its own
    package(&folder, "own", "2026-11-20-210000+0800", Some("own"), None);
    fs::write(folder.join("bug.md"), "mine").unwrap();
    // a file agent moves with its file
    fs::write(folder.join("idea.md"), "mine").unwrap();
    package(
        &folder,
        "idea.md",
        "2026-11-20-220000+0800",
        None,
        Some("idea.md"),
    );
    // an archived agent stays archived, its name kept
    fs::create_dir_all(folder.join(ARCHIVE_DIR)).unwrap();
    package(
        &folder.join(ARCHIVE_DIR),
        "old",
        "2026-11-20-230000+0800",
        Some("old"),
        None,
    );

    let mut bin = Bin::default();
    let merged = merge_older(s, &mut bin);
    let Outcome::Merged(moved) = &merged[0].outcome else {
        panic!("{merged:?}")
    };
    assert_eq!(moved.count, 7, "{moved:?}");
    let mut renamed = moved.renamed.clone();
    renamed.sort();
    assert_eq!(
        renamed,
        vec![
            ("bug.md".into(), "bug-2.md".into()),
            (suffixed("fx-agents-help"), suffixed("fx-agents-help-2")),
            ("idea.md".into(), "idea-2.md".into()),
            (
                format!("z_archive/{}", suffixed("old")),
                format!("z_archive/{}", suffixed("old-2"))
            ),
        ]
    );
    let mut unnamed = moved.unnamed.clone();
    unnamed.sort();
    assert_eq!(unnamed, vec!["Fx-agents-help", "fx-agents-HELP"]);
    assert_eq!(
        typed_name(&into.join(suffixed("fx-agents-help-2"))),
        (None, None)
    );
    assert_eq!(typed_name(&into.join(suffixed("helper"))), (None, None));
    assert_eq!(
        typed_name(&into.join(suffixed("fx-agents-help"))),
        (Some("Fx-agents-help".into()), Some("Fx-agents-help".into())),
        "the one there keeps its name"
    );
    assert_eq!(
        typed_name(&into.join(suffixed("own"))).0.as_deref(),
        Some("own")
    );
    assert_eq!(fs::read_to_string(into.join("bug-2.md")).unwrap(), "mine");
    assert_eq!(fs::read_to_string(into.join("idea-2.md")).unwrap(), "mine");
    let idea = read_agent_json(&into.join(suffixed("idea-2.md"))).unwrap();
    assert_eq!(idea.about.as_deref(), Some("idea-2.md"));
    assert!(!into.join(suffixed("idea.md")).exists());
    let archived = into.join(ARCHIVE_DIR).join(suffixed("old-2"));
    assert_eq!(typed_name(&archived).0.as_deref(), Some("old"));
    let store = conversations::store(&into);
    assert!(store.holder_of_name("fx-agents-help").is_some());
    assert!(store.holder_of_name("own").is_some());
}

#[test]
fn a_held_agent_leaves_its_folder_for_the_next_start() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let folder = older(s, "2026-11-20-scratch-193326");
    let conversation = package(&folder, "busy", STAMP, Some("busy"), None);
    fs::write(folder.join("bug.md"), "a bug").unwrap();
    let mut bin = Bin::default();
    let lock = hold(&conversation);
    let merged = merge_older(s, &mut bin);
    assert_eq!(
        merged[0].outcome,
        Outcome::Held(format!("{STAMP}-busy")),
        "{merged:?}"
    );
    assert!(!merged[0].changed());
    assert!(merged[0].to_string().contains("in use"));
    assert!(bin.trashed.is_empty());
    assert!(folder.join("bug.md").exists(), "nothing moved");
    assert!(!s.join(FOLDER).join("bug.md").exists());
    drop(lock);
    let merged = merge_older(s, &mut bin);
    assert!(
        matches!(merged[0].outcome, Outcome::Merged(_)),
        "the next start: {merged:?}"
    );
    assert!(s.join(FOLDER).join(suffixed("busy")).exists());
}

#[test]
fn an_old_store_with_agents_is_left() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let folder = older(s, "2026-11-14-scratch-101500");
    fs::create_dir_all(folder.join(".microspace/agents/2026-11-14-101500+1100-a")).unwrap();
    fs::write(folder.join("bug.md"), "a bug").unwrap();
    let mut bin = Bin::default();
    let merged = merge_older(s, &mut bin);
    assert_eq!(merged[0].outcome, Outcome::OldStore);
    assert!(merged[0].to_string().contains("old agent store"));
    assert!(folder.join("bug.md").exists());
    assert!(bin.trashed.is_empty());
}

#[test]
fn a_source_gone_counts_as_moved() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    fs::create_dir_all(s.join("into")).unwrap();
    let mut moved = Moved::default();
    for kind in [walked::Kind::File, walked::Kind::Dir] {
        move_entry(&s.join("gone"), &s.join("into/gone"), kind, &mut moved).unwrap();
    }
    assert_eq!(moved.count, 2);
    // a source still there that can't move is a failure
    fs::write(s.join("here"), "").unwrap();
    let err = move_entry(
        &s.join("here"),
        &s.join("no-such-folder/here"),
        walked::Kind::File,
        &mut moved,
    )
    .unwrap_err();
    assert!(err.to_string().contains("not moved"), "{err}");
    assert_eq!(moved.count, 2);
}

#[test]
fn a_folder_the_bin_refuses_is_left_and_tried_again() {
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path();
    let folder = older(s, "2026-11-20-scratch-193326");
    fs::write(folder.join("bug.md"), "a bug").unwrap();
    let mut shut = Bin {
        fail: true,
        ..Bin::default()
    };
    let merged = merge_older(s, &mut shut);
    let Outcome::Failed(why, moved) = &merged[0].outcome else {
        panic!("{merged:?}")
    };
    assert!(why.contains("not in the Bin"), "{why}");
    assert_eq!(moved.count, 1);
    assert!(merged[0].changed());
    assert!(merged[0].to_string().contains("not merged"));
    assert!(folder.exists() && s.join(FOLDER).join("bug.md").exists());
    let mut bin = Bin::default();
    let merged = merge_older(s, &mut bin);
    assert_eq!(
        merged[0].outcome,
        Outcome::Merged(Moved::default()),
        "the next start bins it"
    );
    assert!(!folder.exists());
}

#[test]
fn a_free_name_counts_up_before_the_last_extension() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let free = |name: &str| free_name(d, OsStr::new(name), None);
    assert_eq!(free("a.md"), "a.md");
    fs::write(d.join("a.md"), "").unwrap();
    fs::write(d.join("a-2.md"), "").unwrap();
    assert_eq!(free("a.md"), "a-3.md");
    fs::write(d.join(".x"), "").unwrap();
    assert_eq!(free(".x"), ".x-2", "a leading dot is no extension");
    fs::write(d.join("plain"), "").unwrap();
    assert_eq!(free("plain"), "plain-2");
    // with a package to follow, its name must be free too
    fs::create_dir_all(d.join(suffixed("b.md"))).unwrap();
    assert_eq!(
        free_name(d, OsStr::new("b.md"), Some(&locations::package_suffix())),
        "b-2.md"
    );
}

#[test]
fn a_scratch_folder_that_cannot_be_made_leaves_every_older_folder_failed() {
    let scratch = tempfile::tempdir().unwrap();
    let folder = older(scratch.path(), "old");
    // a file where the scratch microspace goes
    fs::write(scratch.path().join(FOLDER), "in the way").unwrap();
    let mut bin = Bin::default();
    let merged = merge_older(scratch.path(), &mut bin);
    assert_eq!(merged.len(), 1, "{merged:?}");
    assert_eq!(merged[0].folder, folder);
    let Outcome::Failed(why, _) = &merged[0].outcome else {
        panic!("not failed: {:?}", merged[0].outcome)
    };
    assert!(why.contains("can't be made"), "{why}");
    assert!(bin.trashed.is_empty());
    assert!(folder.exists());
}
