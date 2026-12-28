use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::*;

/// a macrospace root and a folder beside it, outside
struct Rig {
    _tmp: tempfile::TempDir,
    outer: PathBuf,
    root: PathBuf,
}

impl Rig {
    /// `root/a/file.txt`, `root/ms/.microspace/`, `root/l/` for the links,
    /// `outside/x`
    fn new() -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let outer = std::fs::canonicalize(tmp.path()).unwrap();
        let root = outer.join("root");
        for folder in ["root/a", "root/ms/.microspace", "root/l", "outside"] {
            std::fs::create_dir_all(outer.join(folder)).unwrap();
        }
        std::fs::write(root.join("a/file.txt"), "x").unwrap();
        std::fs::write(outer.join("outside/x"), "x").unwrap();
        Rig { _tmp: tmp, outer, root }
    }

    /// a link at `at` (from the root) with the text `to`
    fn link(&self, at: &str, to: impl AsRef<Path>) {
        symlink(to, self.root.join(at)).unwrap();
    }

    fn lead(&self, at: &str) -> Option<Lead> {
        Leads::new(&self.root).unwrap().at(Path::new(at))
    }
}

/// an original found inside, at `rel`
fn inside(rig: &Rig, rel: &str, folder: bool) -> Option<Lead> {
    let to = if rel == "." { rig.root.clone() } else { rig.root.join(rel) };
    Some(Lead { to: Some(to), inside: Some((rel.to_owned(), folder)), gone: false })
}

/// an original outside, at `to`
fn outside(to: PathBuf) -> Option<Lead> {
    Some(Lead { to: Some(to), inside: None, gone: false })
}

#[test]
fn a_link_inside_leads_to_its_original_s_path_and_whether_it_is_a_folder() {
    let rig = Rig::new();
    rig.link("l/file", "../a/file.txt");
    rig.link("l/folder", rig.root.join("a"));
    rig.link("l/microspace", "../ms");
    rig.link("l/root", "..");
    assert_eq!(rig.lead("l/file"), inside(&rig, "a/file.txt", false));
    assert_eq!(rig.lead("l/folder"), inside(&rig, "a", true));
    assert_eq!(rig.lead("l/microspace"), inside(&rig, "ms", true));
    assert_eq!(rig.lead("l/root"), inside(&rig, ".", true));
}

#[test]
fn a_file_or_a_folder_leads_nowhere() {
    let rig = Rig::new();
    assert_eq!(rig.lead("a/file.txt"), None);
    assert_eq!(rig.lead("a"), None);
    assert_eq!(rig.lead("a/missing"), None);
}

#[test]
fn a_link_out_of_the_root_gives_its_path_alone_and_nothing_outside_is_looked_at() {
    let rig = Rig::new();
    rig.link("l/out", rig.outer.join("outside/x"));
    // not there: never looked at, so not gone
    rig.link("l/nowhere", rig.outer.join("nowhere/y"));
    // `..` past the root
    rig.link("l/up", "../../outside/x");
    assert_eq!(rig.lead("l/out"), outside(rig.outer.join("outside/x")));
    assert_eq!(rig.lead("l/nowhere"), outside(rig.outer.join("nowhere/y")));
    assert_eq!(rig.lead("l/up"), outside(rig.outer.join("outside/x")));
}

#[test]
fn a_link_on_the_way_is_the_next_hop() {
    let rig = Rig::new();
    // inside, then through a second link, outside
    rig.link("a/hop", rig.outer.join("outside/x"));
    rig.link("l/via", "../a/hop");
    // to `root/b/x`, where `root/b` is a link out to a place not there
    rig.link("b", rig.outer.join("nowhere"));
    rig.link("l/through", "../b/x");
    // a chain of two, inside
    rig.link("a/next", "file.txt");
    rig.link("l/two", "../a/next");
    assert_eq!(rig.lead("l/via"), outside(rig.outer.join("outside/x")));
    assert_eq!(rig.lead("l/through"), outside(rig.outer.join("nowhere/x")));
    assert_eq!(rig.lead("l/two"), inside(&rig, "a/file.txt", false));
}

#[test]
fn a_broken_link_or_a_loop_is_gone() {
    let rig = Rig::new();
    rig.link("l/broken", "../a/missing");
    rig.link("l/through-a-file", "../a/file.txt/inner");
    rig.link("l/loop1", "loop2");
    rig.link("l/loop2", "loop1");
    let gone = |to: PathBuf| Some(Lead { to: Some(to), inside: None, gone: true });
    assert_eq!(rig.lead("l/broken"), gone(rig.root.join("a/missing")));
    assert_eq!(rig.lead("l/through-a-file"), gone(rig.root.join("a/file.txt/inner")));
    let looped = rig.lead("l/loop1").unwrap();
    assert!(looped.gone && looped.inside.is_none(), "{looped:?}");
}

#[test]
fn a_root_reached_through_a_link_still_matches() {
    let rig = Rig::new();
    let through = rig.outer.join("root-link");
    symlink(&rig.root, &through).unwrap();
    rig.link("l/given", through.join("a/file.txt"));
    let lead = Leads::new(&through).unwrap().at(Path::new("l/given")).unwrap();
    assert_eq!(lead.inside, Some(("a/file.txt".to_owned(), false)));
    assert!(!lead.gone);
}

#[cfg(target_os = "macos")]
#[test]
fn an_alias_leads_to_the_path_it_stores_never_resolved() {
    let rig = Rig::new();
    alias(&rig.root.join("l/alias-in"), &rig.root.join("a/file.txt"));
    alias(&rig.root.join("l/alias-out"), &rig.outer.join("outside/x"));
    assert_eq!(rig.lead("l/alias-in"), inside(&rig, "a/file.txt", false));
    assert_eq!(rig.lead("l/alias-out"), outside(rig.outer.join("outside/x")));
    // moved since: gone, not found again
    std::fs::rename(rig.root.join("a/file.txt"), rig.root.join("a/moved.txt")).unwrap();
    let moved = rig.lead("l/alias-in").unwrap();
    assert!(moved.gone, "{moved:?}");
}

/// a Finder alias at `at` to `to`, written as the Finder writes one
#[cfg(target_os = "macos")]
fn alias(at: &Path, to: &Path) {
    use std::os::unix::ffi::OsStrExt;

    use core_foundation_sys::base::{kCFAllocatorDefault, CFIndex, CFRelease};
    use core_foundation_sys::url::{
        kCFURLBookmarkCreationSuitableForBookmarkFile, CFURLCreateBookmarkData, CFURLCreateFromFileSystemRepresentation,
        CFURLRef, CFURLWriteBookmarkDataToFile,
    };

    let url = |path: &Path| -> CFURLRef {
        let bytes = path.as_os_str().as_bytes();
        let len = CFIndex::try_from(bytes.len()).unwrap();
        // SAFETY: `bytes` outlives the call
        unsafe { CFURLCreateFromFileSystemRepresentation(kCFAllocatorDefault, bytes.as_ptr(), len, 0) }
    };
    let (target, file) = (url(to), url(at));
    let mut error = std::ptr::null_mut();
    // SAFETY: the URLs are live, and each object made is released once
    unsafe {
        let data = CFURLCreateBookmarkData(
            kCFAllocatorDefault,
            target,
            kCFURLBookmarkCreationSuitableForBookmarkFile,
            std::ptr::null(),
            std::ptr::null(),
            &mut error,
        );
        assert!(!data.is_null(), "no bookmark for {}", to.display());
        let written = CFURLWriteBookmarkDataToFile(data, file, 0, &mut error);
        assert!(written != 0, "no alias at {}", at.display());
        CFRelease(data.cast());
        CFRelease(target.cast());
        CFRelease(file.cast());
    }
}
