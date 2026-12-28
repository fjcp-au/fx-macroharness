//! The watcher's filter: what an open level may show is kept, the rest of
//! the tree dropped, and a path FSEvents names with its links resolved named
//! again as the hub does.

use super::*;

/// `/m/ms` and `/m/ms/src` open
fn open() -> BTreeSet<PathBuf> {
    ["/m/ms", "/m/ms/src"].into_iter().map(PathBuf::from).collect()
}

fn kept(path: &str) -> bool {
    keep(&open(), Path::new(path))
}

#[test]
fn an_open_folder_its_children_and_its_ancestors_are_kept() {
    assert!(kept("/m/ms"), "the folder itself");
    assert!(kept("/m/ms/a.txt"), "a file in it");
    assert!(kept("/m/ms/new"), "a folder made in it");
    assert!(kept("/m/ms/src/lib.rs"), "a file in the other");
    assert!(kept("/m"), "an ancestor, moved or removed");
}

#[test]
fn an_event_deep_under_an_open_folder_or_elsewhere_is_dropped() {
    assert!(!kept("/m/ms/target/debug/build.o"), "two below an open folder");
    assert!(!kept("/m/ms/src/deep/x.rs"), "below a child of one");
    assert!(!kept("/m/other/a.txt"), "a folder not open");
    assert!(!kept("/m/msx/a.txt"), "a name that only starts the same");
    assert!(!kept("/m/ms/.git/index"), "inside a repository's own folder");
}

#[test]
fn a_gitignore_above_or_in_an_open_folder_and_the_exclude_file_are_kept() {
    assert!(kept("/m/.gitignore"), "in an ancestor");
    assert!(kept("/m/ms/.gitignore"), "in the folder");
    assert!(!kept("/m/other/.gitignore"), "beside it");
    assert!(!kept("/m/ms/src/deep/.gitignore"), "below it");
    assert!(kept("/m/.git/info/exclude"));
    assert!(kept("/elsewhere/.git/info/exclude"));
}

#[test]
fn a_resolved_path_is_named_as_the_hub_does_and_one_outside_the_roots_dropped() {
    let folders = Folders {
        roots: vec![(PathBuf::from("/private/m"), PathBuf::from("/m"))],
        open: open(),
    };
    assert_eq!(folders.kept(Path::new("/private/m/ms/a.txt")), Some(PathBuf::from("/m/ms/a.txt")));
    assert_eq!(folders.kept(Path::new("/private/m")), Some(PathBuf::from("/m")));
    assert_eq!(folders.kept(Path::new("/private/m/ms/target/x")), None);
    let unresolved = folders.kept(Path::new("/m/ms/a.txt"));
    assert_eq!(unresolved, None, "not under a root as FSEvents names it");
}

#[test]
fn a_write_to_contents_or_metadata_is_dropped_but_not_to_an_ignore_file() {
    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind, RemoveKind, RenameMode};
    let file = Path::new("/m/ms/a.log");
    let write = EventKind::Modify(ModifyKind::Data(DataChange::Content));
    let meta = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any));
    assert!(!shown(&write, file), "an append to a log");
    assert!(!shown(&meta, file), "a touch");
    assert!(!shown(&EventKind::Access(AccessKind::Any), file), "a read");
    assert!(shown(&write, Path::new("/m/.gitignore")));
    assert!(shown(&write, Path::new("/m/.git/info/exclude")));
    assert!(shown(&EventKind::Create(CreateKind::File), file));
    assert!(shown(&EventKind::Remove(RemoveKind::Any), file));
    let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
    assert!(shown(&rename, file));
    assert!(shown(&EventKind::Modify(ModifyKind::Any), file), "FSEvents' merged changes");
    assert!(shown(&EventKind::Any, file));
}
