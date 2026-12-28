use std::fs;

use microprotocol::file_session::FileId;

use super::*;

const BODY: &str =
    "a file with enough in it to be worth searching for by its content, twice over\n";

#[test]
fn a_sha256_is_the_files_bytes_in_hex() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("abc");
    fs::write(&file, "abc").unwrap();
    assert_eq!(
        sha256_of(&file).as_deref(),
        Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    );
    assert_eq!(sha256_of(&dir.path().join("none")), None);
}

#[test]
fn a_hash_has_the_size_and_a_value_a_search_can_use() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.md");
    fs::write(&file, BODY).unwrap();
    let hash = hash_of(&file).unwrap();
    assert!(hash.is_usable());
    assert_eq!(hash.size, BODY.len() as u64);
    assert_eq!(Some(hash.value.clone()), sha256_of(&file));
    assert!(hash.at.contains('T'), "a date and time: {}", hash.at);

    // a folder, a missing file: none
    assert_eq!(hash_of(dir.path()), None);
    assert_eq!(hash_of(&dir.path().join("none")), None);

    // one too big is not hashed
    let big = dir.path().join("big");
    fs::File::create(&big)
        .unwrap()
        .set_len(MAX_HASH_SIZE + 1)
        .unwrap();
    assert_eq!(hash_of(&big), None);
}

#[test]
fn an_editors_hash_takes_the_files_size_and_must_be_usable() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.md");
    fs::write(&file, BODY).unwrap();
    let value = sha256_of(&file).unwrap();
    let hash = hash_with(&file, &value).unwrap();
    assert_eq!(
        (hash.value.as_str(), hash.size),
        (value.as_str(), BODY.len() as u64)
    );
    assert_eq!(hash, hash_of(&file).unwrap());

    assert_eq!(hash_with(&file, "ab"), None, "too short to match on");
    assert_eq!(
        hash_with(&file, &value.to_uppercase()),
        None,
        "not lowercase"
    );
    assert_eq!(hash_with(&dir.path().join("none"), &value), None);
}

#[test]
fn an_identity_is_the_files_own() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.md");
    fs::write(&file, BODY).unwrap();
    let id = id_of(&file).unwrap();
    assert!(id.same_file(&FileId::of(&file).unwrap()));
    assert_eq!(id.volume.is_some(), cfg!(target_os = "macos"));
    assert_eq!(id_of(&dir.path().join("none")), None);

    // a rename keeps it, a copy has another
    let moved = dir.path().join("b.md");
    fs::rename(&file, &moved).unwrap();
    assert!(id.same_file(&id_of(&moved).unwrap()));
    let copy = dir.path().join("c.md");
    fs::copy(&moved, &copy).unwrap();
    assert!(!id.same_file(&id_of(&copy).unwrap()));
}

/// no link is followed to a file to hash: a link to it, or a linked folder
/// on the way, has no hash
#[test]
fn a_file_through_a_link_has_no_hash() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("a.md");
    fs::write(&file, BODY).unwrap();
    let value = sha256_of(&file).unwrap();
    std::os::unix::fs::symlink(&file, dir.path().join("ln.md")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).unwrap();
    for path in [dir.path().join("ln.md"), dir.path().join("out/a.md")] {
        assert_eq!(hash_of(&path), None, "{}", path.display());
        assert_eq!(sha256_of(&path), None, "{}", path.display());
        assert_eq!(hash_with(&path, &value), None, "{}", path.display());
    }
}

/// a file reached only through a link out of the root is not located there
#[cfg(target_os = "macos")]
#[test]
fn a_file_behind_a_link_is_not_located() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.md"), BODY).unwrap();
    let id = id_of(&root.join("a.md")).unwrap();
    fs::rename(root.join("a.md"), outside.path().join("a.md")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("out")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("a.md"), root.join("ln.md")).unwrap();
    assert_eq!(locate(root, &id), None);
}

#[cfg(target_os = "macos")]
#[test]
fn a_file_is_located_by_its_identity_below_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("docs/deep")).unwrap();
    fs::create_dir_all(root.join(".hidden")).unwrap();
    fs::write(root.join("a.md"), BODY).unwrap();
    let id = id_of(&root.join("a.md")).unwrap();
    assert_eq!(locate(root, &id).as_deref(), Some("a.md"));

    fs::rename(root.join("a.md"), root.join("docs/deep/b.md")).unwrap();
    assert_eq!(locate(root, &id).as_deref(), Some("docs/deep/b.md"));

    // never into a dot-folder
    fs::rename(root.join("docs/deep/b.md"), root.join(".hidden/b.md")).unwrap();
    assert_eq!(locate(root, &id), None);

    // gone: no path
    fs::remove_file(root.join(".hidden/b.md")).unwrap();
    assert_eq!(locate(root, &id), None);

    // a file on another volume is not this one's: the volume differs
    fs::write(root.join("c.md"), BODY).unwrap();
    let other = id_of(&root.join("c.md")).unwrap();
    let elsewhere = FileId {
        volume: Some("00000000-0000-0000-0000-000000000000".into()),
        ..other.clone()
    };
    assert_eq!(locate(root, &elsewhere), None);
    assert_eq!(locate(root, &other).as_deref(), Some("c.md"));

    // the root itself is not a match
    let root_id = id_of(root).unwrap();
    assert_eq!(locate(root, &root_id), None);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn nothing_is_located_where_there_is_no_lookup() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.md"), BODY).unwrap();
    let id = id_of(&dir.path().join("a.md")).unwrap();
    assert_eq!(locate(dir.path(), &id), None);
}
