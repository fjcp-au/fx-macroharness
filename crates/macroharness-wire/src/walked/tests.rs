//! The harness's door to the no-follow walk, in a real folder (inside the sandbox: the walk opens the folders above
//! it with `O_SEARCH`). Declared links, and a link swapped in mid-walk, are the walk's own tests, in microprotocol-util

use super::*;
use std::os::unix::fs::symlink;

/// a fresh folder by its real path, with a file `inside/secret` beside a folder `own`
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(base.join("inside")).unwrap();
    std::fs::write(base.join("inside/secret"), "the target").unwrap();
    std::fs::create_dir_all(base.join("own")).unwrap();
    (dir, base)
}

#[test]
fn an_undeclared_link_is_refused_naming_its_target() {
    let (_dir, base) = fixture();
    symlink(base.join("inside/secret"), base.join("own/note")).unwrap();
    symlink(base.join("inside"), base.join("own/folder")).unwrap();
    let err = read(&base.join("own/note")).unwrap_err();
    let refused = link_refused(&err).expect("a LinkRefused");
    assert_eq!(refused.path, base.join("own/note"));
    assert_eq!(refused.target, base.join("inside/secret"));
    // through a linked folder too, and for every kind of access
    let through = base.join("own/folder/secret");
    assert!(link_refused(&read(&through).unwrap_err()).is_some());
    assert!(link_refused(&metadata(&through).unwrap_err()).is_some());
    assert!(link_refused(&entries(&base.join("own/folder")).unwrap_err()).is_some());
    assert!(link_refused(&real(&base.join("own/folder")).unwrap_err()).is_some());
    assert!(!is_dir(&base.join("own/folder")));
    assert!(!is_file(&through));
    assert_eq!(kind(&base.join("own/folder")).unwrap(), Kind::Link);
}

#[test]
fn plain_files_and_folders_are_read_and_listed() {
    let (_dir, base) = fixture();
    assert_eq!(read_to_string(&base.join("inside/secret")).unwrap(), "the target");
    assert_eq!(metadata(&base.join("inside/secret")).unwrap().len(), 10);
    assert!(is_dir(&base.join("inside")));
    assert!(is_file(&base.join("inside/secret")));
    let names: Vec<_> = entries(&base).unwrap().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["inside", "own"]);
    assert_eq!(real(&base.join("inside/./")).unwrap(), base.join("inside"));
}

#[test]
fn a_fifo_is_refused_before_it_is_opened_so_a_read_never_blocks() {
    let (_dir, base) = fixture();
    let fifo = base.join("own/pipe");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    assert_eq!(kind(&fifo).unwrap(), Kind::Other);
    assert!(!is_file(&fifo));
    // with no writer, an open would block here
    assert!(open(&fifo).is_err());
    assert!(read(&fifo).is_err());
}

#[test]
fn a_declared_link_to_a_fifo_is_refused_and_never_waits_for_a_writer() {
    let (_dir, base) = fixture();
    let fifo = base.join("inside/pipe");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    let link = base.join("own/pipe");
    symlink(&fifo, &link).unwrap();
    let links = Declared::new([(link.clone(), fifo.clone())]);
    // the check before the open sees a link, not a FIFO: only the open itself can refuse it
    assert_eq!(kind(&link).unwrap(), Kind::Link);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(open_declaring(&link, &links).map(drop)));
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(opened) => assert!(opened.is_err(), "a FIFO behind a declared link was opened"),
        Err(_) => {
            // release the waiting open with a writer, then fail
            drop(std::fs::OpenOptions::new().write(true).open(&fifo));
            panic!("the open waited on a FIFO behind a declared link");
        }
    }
}

#[test]
fn a_link_in_the_path_to_a_start_folder_is_followed_and_links_below_it_are_not() {
    let (_dir, base) = fixture();
    symlink(base.join("own"), base.join("alias")).unwrap();
    symlink(base.join("inside"), base.join("own/folder")).unwrap();
    let start = root(&base.join("alias")).unwrap();
    assert_eq!(start.path(), base.join("own"));
    assert!(link_refused(&start.open_rel(Path::new("folder")).unwrap_err()).is_some());
}

#[test]
fn the_systems_own_links_are_followed() {
    assert_eq!(kind(Path::new("/tmp")).unwrap(), Kind::Link);
    // followed, not refused: outside the sandbox it reaches `/private/tmp`; inside, the sandbox may refuse the open
    match real(Path::new("/tmp")) {
        Ok(reached) => assert_eq!(reached, Path::new("/private/tmp")),
        Err(err) => assert!(link_refused(&err).is_none(), "{err}"),
    }
}

#[test]
fn a_removal_unlinks_a_link_and_never_its_target() {
    let (_dir, base) = fixture();
    symlink(base.join("inside"), base.join("own/folder")).unwrap();
    symlink(base.join("inside/secret"), base.join("own/note")).unwrap();
    remove(&base.join("own/folder")).unwrap();
    remove(&base.join("own/note")).unwrap();
    assert!(entries(&base.join("own")).unwrap().is_empty());
    assert_eq!(read_to_string(&base.join("inside/secret")).unwrap(), "the target");
    // a folder is emptied by handles, then removed
    remove(&base.join("inside")).unwrap();
    assert!(!base.join("inside").exists());
}

#[test]
fn a_whole_write_replaces_a_link_and_never_writes_through_it() {
    let (_dir, base) = fixture();
    symlink(base.join("inside/secret"), base.join("own/note")).unwrap();
    write_whole(&base.join("own/note"), b"new", 0o600).unwrap();
    assert_eq!(kind(&base.join("own/note")).unwrap(), Kind::File);
    assert_eq!(read_to_string(&base.join("own/note")).unwrap(), "new");
    assert_eq!(read_to_string(&base.join("inside/secret")).unwrap(), "the target");
    // nothing staged is left beside it
    assert_eq!(entries(&base.join("own")).unwrap().len(), 1);
    // and through a linked folder, nothing is written at all
    symlink(base.join("inside"), base.join("folder")).unwrap();
    assert!(link_refused(&write_whole(&base.join("folder/secret"), b"x", 0o600).unwrap_err()).is_some());
    assert_eq!(read_to_string(&base.join("inside/secret")).unwrap(), "the target");
}

#[test]
fn folders_are_made_below_the_deepest_one_reached_and_never_through_a_link() {
    let (_dir, base) = fixture();
    let made = create_dir_all(&base.join("own/a/b")).unwrap();
    assert_eq!(made.path(), base.join("own/a/b"));
    assert!(is_dir(&base.join("own/a/b")));
    symlink(base.join("inside"), base.join("folder")).unwrap();
    assert!(link_refused(&create_dir_all(&base.join("folder/c")).unwrap_err()).is_some());
    assert!(!base.join("inside/c").exists());
}

#[test]
fn a_rename_moves_the_entry_itself() {
    let (_dir, base) = fixture();
    symlink(base.join("inside/secret"), base.join("own/note")).unwrap();
    rename(&base.join("own/note"), &base.join("moved")).unwrap();
    assert_eq!(kind(&base.join("moved")).unwrap(), Kind::Link);
    rename(&base.join("inside/secret"), &base.join("own/secret")).unwrap();
    assert_eq!(read_to_string(&base.join("own/secret")).unwrap(), "the target");
}
