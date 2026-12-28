//! The tests that make a real `secrets` folder are named `outside_`: MICA's
//! sandbox denies making one anywhere, even in a temporary folder

use std::fs;
use std::os::unix::fs::PermissionsExt;

use macroharness_push::{Device, Environment};

use super::*;
use crate::viewer::Remembered;

/// fake tokens: hex, and never a real phone's
const FAKE: &str = "fa4e70ce00112233";

fn macrospace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".macrospace")).unwrap();
    dir
}

fn phone(token: &str) -> Device {
    Device::new(token.into(), Environment::Sandbox)
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_files_are_in_the_secrets_folder() {
    let root = Path::new("/m");
    assert_eq!(Credentials::dir(root), Path::new("/m/.macrospace/secrets"));
    assert_eq!(
        Credentials::file(root),
        Path::new("/m/.macrospace/secrets/credentials.json")
    );
}

#[test]
fn a_macrospace_with_no_credentials_file_has_no_phones_and_writes_nothing() {
    let dir = macrospace();
    let root = dir.path();
    assert_eq!(Credentials::read(root).unwrap(), Credentials::default());
    assert!(!Credentials::dir(root).exists());
}

#[test]
fn outside_a_new_install_writes_only_the_credentials_file() {
    let dir = macrospace();
    let root = dir.path();
    let kept = Credentials {
        devices: vec![phone(FAKE)],
    };
    kept.save(root).unwrap();
    assert!(!Remembered::file(root).exists());
    assert_eq!(mode(&Credentials::dir(root)), 0o700);
    assert_eq!(mode(&Credentials::file(root)), 0o600);
    assert_eq!(Credentials::read(root).unwrap(), kept);
    let names: Vec<_> = fs::read_dir(Credentials::dir(root))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["credentials.json"], "nothing left beside it");
}

#[test]
fn outside_a_loose_folder_or_a_stray_temporary_file_is_put_right() {
    let dir = macrospace();
    let root = dir.path();
    fs::create_dir(Credentials::dir(root)).unwrap();
    fs::set_permissions(Credentials::dir(root), fs::Permissions::from_mode(0o755)).unwrap();
    let stray = Credentials::file(root).with_extension("json.tmp");
    fs::write(&stray, "left by a crash").unwrap();
    fs::set_permissions(&stray, fs::Permissions::from_mode(0o644)).unwrap();
    Credentials {
        devices: vec![phone(FAKE)],
    }
    .save(root)
    .unwrap();
    assert_eq!(mode(&Credentials::dir(root)), 0o700);
    assert_eq!(mode(&Credentials::file(root)), 0o600);
    assert!(!stray.exists());
}

#[test]
fn no_macrospace_folder_no_file() {
    let dir = tempfile::tempdir().unwrap();
    Credentials {
        devices: vec![phone(FAKE)],
    }
    .save(dir.path())
    .unwrap();
    assert!(!dir.path().join(".macrospace").exists());
}

#[test]
fn outside_a_file_that_is_not_the_current_format_is_an_error_quoting_no_value() {
    let dir = macrospace();
    let root = dir.path();
    fs::create_dir(Credentials::dir(root)).unwrap();
    let file = Credentials::file(root);
    for text in [
        "not json".to_string(),
        format!(r#"{{"devices":[{{"token":"{FAKE}","environment":"{FAKE}"}}]}}"#),
        format!(r#"{{"devices":"{FAKE}"}}"#),
        format!(r#"{{"{FAKE}":[]}}"#),
        format!(r#"{{"devices":[{{"token":"{FAKE}""#),
    ] {
        fs::write(&file, &text).unwrap();
        let err = Credentials::read(root).unwrap_err();
        assert!(err.starts_with(&file.display().to_string()), "{err}");
        assert!(!err.contains(FAKE), "a value in the error: {err}");
    }
}

#[test]
fn outside_a_link_at_the_secrets_folder_is_refused() {
    let dir = macrospace();
    let root = dir.path();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), Credentials::dir(root)).unwrap();
    let kept = Credentials {
        devices: vec![phone(FAKE)],
    };
    let err = kept.save(root).unwrap_err();
    assert!(!err.to_string().contains(FAKE));
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}
