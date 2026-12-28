use std::fs;
use std::path::Path;

use microprotocol::file_session::{FileHash, FileId};
use microprotocol::repair::CwdId;

use super::*;

const BODY: &str =
    "a file with enough in it to be worth searching for by its content, twice over\n";

/// the identity and hash a conversation would have kept of the file at `path`
fn recorded(root: &Path, path: &str) -> (FileId, FileHash) {
    let file = root.join(path);
    (ident::id_of(&file).unwrap(), ident::hash_of(&file).unwrap())
}

fn free(_: &str) -> bool {
    false
}

#[test]
fn a_file_where_it_was_is_here() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.md"), BODY).unwrap();
    let (id, hash) = recorded(dir.path(), "a.md");
    assert_eq!(
        ladder(dir.path(), "a.md", Some(&id), Some(&hash), &[], &free),
        Ladder::Here
    );
}

#[test]
fn a_renamed_file_is_found_by_its_identity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("docs/deep")).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    let (id, hash) = recorded(root, "a.md");
    fs::rename(root.join("a.md"), root.join("docs/deep/b.md")).unwrap();
    assert_eq!(
        ladder(root, "a.md", Some(&id), Some(&hash), &[], &free),
        Ladder::Moved("docs/deep/b.md".into())
    );
    // with no hash either (where the platform looks the identity up)
    #[cfg(target_os = "macos")]
    assert_eq!(
        ladder(root, "a.md", Some(&id), None, &[], &free),
        Ladder::Moved("docs/deep/b.md".into())
    );
}

#[test]
fn a_file_copied_and_removed_is_found_by_its_content() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    let (id, hash) = recorded(root, "a.md");
    // an editor's atomic save, a checkout: another inode with the content
    fs::copy(root.join("a.md"), root.join("docs/renamed.md")).unwrap();
    fs::remove_file(root.join("a.md")).unwrap();
    assert_eq!(
        ladder(root, "a.md", Some(&id), Some(&hash), &[], &free),
        Ladder::Moved("docs/renamed.md".into())
    );
    // with no identity at all
    assert_eq!(
        ladder(root, "a.md", None, Some(&hash), &[], &free),
        Ladder::Moved("docs/renamed.md".into())
    );
}

#[test]
fn a_file_changed_and_moved_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.md"), BODY).unwrap();
    let (_, hash) = recorded(root, "a.md");
    fs::remove_file(root.join("a.md")).unwrap();
    fs::write(root.join("b.md"), BODY.replace("twice", "thrice")).unwrap();
    assert_eq!(
        ladder(root, "a.md", None, Some(&hash), &[], &free),
        Ladder::Gone { limited: false }
    );
    assert_eq!(
        ladder(root, "a.md", None, None, &[], &free),
        Ladder::Gone { limited: false }
    );
}

#[test]
fn a_small_file_is_never_searched_for_by_its_content() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.md"), "tiny\n").unwrap();
    let (_, hash) = recorded(root, "a.md");
    fs::copy(root.join("a.md"), root.join("b.md")).unwrap();
    fs::remove_file(root.join("a.md")).unwrap();
    assert_eq!(
        ladder(root, "a.md", None, Some(&hash), &[], &free),
        Ladder::Gone { limited: false }
    );
}

#[test]
fn a_hash_that_cant_be_matched_on_is_not_searched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("b.md"), BODY).unwrap();
    let hash = FileHash::sha256("ab", BODY.len() as u64, "m");
    assert_eq!(
        ladder(root, "a.md", None, Some(&hash), &[], &free),
        Ladder::Gone { limited: false }
    );
}

#[test]
fn several_copies_are_not_chosen_between_unless_one_has_the_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("x")).unwrap();
    fs::create_dir_all(root.join("y")).unwrap();
    fs::write(root.join("docs.md"), BODY).unwrap();
    let (_, hash) = recorded(root, "docs.md");
    fs::remove_file(root.join("docs.md")).unwrap();
    fs::write(root.join("x/one.md"), BODY).unwrap();
    fs::write(root.join("y/two.md"), BODY).unwrap();
    assert_eq!(
        ladder(root, "docs.md", None, Some(&hash), &[], &free),
        Ladder::Several(vec!["x/one.md".into(), "y/two.md".into()])
    );

    // one has the old name: that one
    fs::write(root.join("y/docs.md"), BODY).unwrap();
    assert_eq!(
        ladder(root, "docs.md", None, Some(&hash), &[], &free),
        Ladder::Moved("y/docs.md".into())
    );

    // a copy that has a conversation of its own is not a match
    let taken = |path: &str| path == "y/docs.md" || path == "x/one.md";
    assert_eq!(
        ladder(root, "docs.md", None, Some(&hash), &[], &taken),
        Ladder::Moved("y/two.md".into())
    );
}

#[test]
fn a_search_skips_dot_folders_excluded_ones_and_other_microspaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in [".hidden", "target", "sub/.microspace"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("a.md"), BODY).unwrap();
    let (_, hash) = recorded(root, "a.md");
    fs::remove_file(root.join("a.md")).unwrap();
    for path in [".hidden/a.md", "target/a.md", "sub/a.md"] {
        fs::write(root.join(path), BODY).unwrap();
    }
    let exclude = [CString::new("target").unwrap()];
    assert_eq!(
        ladder(root, "a.md", None, Some(&hash), &exclude, &free),
        Ladder::Gone { limited: false }
    );
}

#[test]
fn a_search_stops_at_its_bounds_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("target.md"), BODY).unwrap();
    let (_, hash) = recorded(root, "target.md");
    fs::remove_file(root.join("target.md")).unwrap();
    // more files of the same size, each unlike it, than are ever read
    for number in 0..MAX_HASHED + 20 {
        let text = format!("{number:0width$}", width = BODY.len());
        fs::write(root.join(format!("f{number}.md")), text).unwrap();
    }
    assert_eq!(
        ladder(root, "target.md", None, Some(&hash), &[], &free),
        Ladder::Gone { limited: true }
    );
}

#[test]
fn the_choice_puts_the_old_name_and_the_nearest_folder_first() {
    let found = |paths: &[&str]| {
        paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(choose(Vec::new(), "a.md"), Choice::None);
    assert_eq!(
        choose(found(&["x/b.md"]), "a.md"),
        Choice::One("x/b.md".into())
    );
    assert_eq!(
        choose(found(&["x/b.md", "y/a.md"]), "a.md"),
        Choice::One("y/a.md".into())
    );
    assert_eq!(
        choose(
            found(&["z/a.md", "docs/a.md", "docs/deep/b.md"]),
            "docs/deep/a.md"
        ),
        Choice::Several(found(&["docs/a.md", "z/a.md", "docs/deep/b.md"]))
    );
    let many: Vec<String> = (0..12).map(|n| format!("d{n:02}/b.md")).collect();
    let Choice::Several(chosen) = choose(many, "a.md") else {
        panic!("not several")
    };
    assert_eq!(chosen.len(), microprotocol::file_session::MAX_CANDIDATES);
}

/// a folder `docs/api` with these files, and the record a conversation kept
fn folder_with(root: &Path, names: &[&str]) -> CwdId {
    let folder = root.join("docs/api");
    fs::create_dir_all(&folder).unwrap();
    for name in names {
        fs::write(folder.join(name), "x").unwrap();
    }
    let mut record = CwdId::of(&folder).unwrap();
    record.dir_id = ident::id_of(&folder).unwrap();
    record
}

const NAMES: [&str; 5] = ["a.md", "b.md", "c.md", "d.md", "e.md"];

#[test]
fn a_folder_where_it_was_is_here() {
    let dir = tempfile::tempdir().unwrap();
    let record = folder_with(dir.path(), &NAMES);
    assert_eq!(
        folder_ladder(dir.path(), "docs/api", &record, &[]),
        Folder::Here
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_renamed_folder_is_paired_by_its_identity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = folder_with(root, &NAMES);
    fs::create_dir_all(root.join("ref")).unwrap();
    fs::rename(root.join("docs/api"), root.join("ref/api2")).unwrap();
    assert_eq!(
        folder_ladder(root, "docs/api", &record, &[]),
        Folder::Paired("ref/api2".into())
    );
}

#[test]
fn a_copied_folder_with_the_same_names_is_only_proposed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = folder_with(root, &NAMES);
    // another folder, another identity, the same files
    fs::create_dir_all(root.join("ref/api")).unwrap();
    for name in NAMES {
        fs::write(root.join("ref/api").join(name), "x").unwrap();
    }
    fs::remove_dir_all(root.join("docs/api")).unwrap();
    assert_eq!(
        folder_ladder(root, "docs/api", &record, &[]),
        Folder::Proposed("ref/api".into())
    );
}

#[test]
fn two_folders_that_fit_equally_are_neither_proposed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = folder_with(root, &NAMES);
    for folder in ["one", "two"] {
        fs::create_dir_all(root.join(folder)).unwrap();
        for name in NAMES {
            fs::write(root.join(folder).join(name), "x").unwrap();
        }
    }
    fs::remove_dir_all(root.join("docs/api")).unwrap();
    assert_eq!(
        folder_ladder(root, "docs/api", &record, &[]),
        Folder::Nothing
    );
}

#[test]
fn a_folder_with_too_few_names_is_never_guessed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = folder_with(root, &["a.md", "b.md"]);
    fs::create_dir_all(root.join("ref/api")).unwrap();
    for name in ["a.md", "b.md"] {
        fs::write(root.join("ref/api").join(name), "x").unwrap();
    }
    fs::remove_dir_all(root.join("docs/api")).unwrap();
    assert_eq!(
        folder_ladder(root, "docs/api", &record, &[]),
        Folder::Nothing
    );
}

#[test]
fn a_folder_with_other_contents_is_not_a_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = folder_with(root, &NAMES);
    fs::create_dir_all(root.join("ref/api")).unwrap();
    for name in ["a.md", "b.md", "c.md", "x.md", "y.md", "z.md"] {
        fs::write(root.join("ref/api").join(name), "x").unwrap();
    }
    fs::remove_dir_all(root.join("docs/api")).unwrap();
    assert_eq!(
        folder_ladder(root, "docs/api", &record, &[]),
        Folder::Nothing
    );
}

/// no link is followed: a link where the file was is no file there, and a
/// linked folder holding it is never searched
#[test]
fn a_linked_file_or_folder_is_neither_here_nor_searched() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.md"), BODY).unwrap();
    let (id, hash) = recorded(root, "a.md");
    fs::rename(root.join("a.md"), outside.path().join("a.md")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("a.md"), root.join("a.md")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("out")).unwrap();
    assert_eq!(
        ladder(root, "a.md", Some(&id), Some(&hash), &[], &free),
        Ladder::Gone { limited: false }
    );
}

/// no link is followed: a link where the folder was is not it, and a linked
/// folder holding it is neither paired nor proposed
#[test]
fn a_linked_folder_is_neither_here_nor_paired() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = folder_with(root, &NAMES);
    fs::rename(root.join("docs/api"), outside.path().join("api")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("api"), root.join("docs/api")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("ref")).unwrap();
    assert_eq!(
        folder_ladder(root, "docs/api", &record, &[]),
        Folder::Nothing
    );
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
fn git_ignores_count_within_a_microspace_only_when_it_is_not_itself_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    fs::write(root.join(".gitignore"), "*.log\nscratch/\n").unwrap();
    fs::create_dir_all(root.join("scratch")).unwrap();
    for folder in [root.to_path_buf(), root.join("scratch")] {
        fs::write(folder.join("a.md"), BODY).unwrap();
        fs::write(folder.join("x.log"), BODY).unwrap();
    }
    let paths = ["a.md".to_string(), "x.log".to_string()];
    // a microspace of its own in the repository: what git ignores in it
    assert_eq!(
        git_ignored(root, &paths),
        BTreeSet::from(["x.log".to_string()])
    );
    // one inside an ignored folder (scratch, tmp/): everything would be
    // ignored, so nothing is told apart
    assert!(git_ignored(&root.join("scratch"), &paths).is_empty());
}
