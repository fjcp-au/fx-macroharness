use std::fs;

use super::*;

/// settings over a temp macrospace, with nothing of the user's
fn settings(dir: &Path) -> Settings {
    let mut settings = Settings::new(dir.join("root"));
    fs::create_dir_all(dir.join("root/.macrospace")).unwrap();
    settings.user_config = dir.join("user-config");
    settings.state_dir = dir.join("state");
    settings.scratch = dir.join("scratch");
    settings
}

/// a conversation directory in `convos`, with an old `meta.json`
fn old_conversation(convos: &Path, name: &str) -> PathBuf {
    let path = convos.join(name);
    fs::create_dir_all(path.join("segments")).unwrap();
    fs::write(
        path.join("segments/2026-11-16T000000Z.jsonl"),
        concat!(
            r#"{"format":"mica-conversation-segment","version":1,"#,
            r#""opened":"2026-11-16T11:00:00+11:00","previous":null}"#,
            "\n"
        ),
    )
    .unwrap();
    fs::write(path.join("meta.json"), r#"{"old": true}"#).unwrap();
    path
}

fn paths(findings: &[DataFinding]) -> Vec<String> {
    findings
        .iter()
        .map(|f| f.path.display().to_string())
        .collect()
}

#[test]
fn nothing_to_read_is_nothing_found() {
    let dir = tempfile::tempdir().unwrap();
    assert!(check(&settings(dir.path())).is_empty());
}

#[test]
fn each_microspace_of_the_root_and_the_scratch_is_checked() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path());
    let ms = settings.root.join("a/b");
    let found = old_conversation(&ms.join(".microspace/convos"), "2026-11-16-100000+1100");
    fs::create_dir_all(ms.join(".microspace")).unwrap();
    let scratched = dir.path().join("scratch/s1");
    let other = old_conversation(
        &scratched.join(".microspace/convos"),
        "2026-11-16-110000+1100",
    );
    let findings = check(&settings);
    assert_eq!(
        paths(&findings),
        [
            found.join("meta.json").display().to_string(),
            other.join("meta.json").display().to_string()
        ]
    );
    assert!(findings[0].reason.contains("meta.json"));
    // and `lines` is what `--check-data` prints
    assert!(lines(&findings)[0].starts_with("{\"path\":"));
}

#[test]
fn rooted_at_the_scratch_macrospace_each_microspace_is_walked_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings(dir.path());
    settings.root = dir.path().join("scratch");
    let scratched = settings.root.join("s1");
    let found = old_conversation(
        &scratched.join(".microspace/convos"),
        "2026-11-16-110000+1100",
    );
    assert_eq!(
        conversation_dirs(&settings),
        [scratched.join(".microspace/convos")]
    );
    assert_eq!(
        paths(&check(&settings)),
        [found.join("meta.json").display().to_string()]
    );
}

#[test]
fn an_anonymous_harness_checks_its_folders_conversations_in_the_state_dir() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings(dir.path());
    let folder = dir.path().join("folder");
    fs::create_dir_all(&folder).unwrap();
    let location = folder.display().to_string();
    settings.anonymous = true;
    settings.folders = vec![location.clone()];
    assert!(check(&settings).is_empty());
    let convos = conversations::anonymous_directory(&settings.state_dir, &location);
    let found = old_conversation(&convos, "2026-11-16-100000+1100");
    assert_eq!(
        paths(&check(&settings)),
        [found.join("meta.json").display().to_string()]
    );
    // a `.microspace` that is a link makes no microspace: the state dir's are still the ones checked
    let elsewhere = dir.path().join("elsewhere");
    old_conversation(&elsewhere.join(".microspace/convos"), "2026-11-16-110000+1100");
    std::os::unix::fs::symlink(elsewhere.join(".microspace"), folder.join(".microspace")).unwrap();
    assert_eq!(
        paths(&check(&settings)),
        [found.join("meta.json").display().to_string()]
    );
}

#[test]
fn the_state_and_config_files_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings(dir.path());
    let remembered = settings.root.join(".macrospace/harness.local.json");
    fs::write(&remembered, r#"{"open": []}"#).unwrap();
    let config = settings.root.join(".macrospace/config.toml");
    fs::write(&config, "format = \"fx-macrospace\"\nversion = 1\n").unwrap();
    fs::create_dir_all(&settings.user_config).unwrap();
    let apns = settings.user_config.join("apns.toml");
    fs::write(&apns, "key = 1\n").unwrap();
    settings.apns = Some(apns.clone());
    let findings = check(&settings);
    let found = paths(&findings);
    for file in [&config, &remembered, &apns] {
        assert!(found.contains(&file.display().to_string()), "{file:?}");
    }
    assert_eq!(findings.len(), 3, "{findings:?}");
    for finding in &findings {
        assert!(
            !finding.reason.contains(&finding.path.display().to_string()),
            "{finding:?}: the path is not in the reason"
        );
        assert!(
            !finding.reason.contains("fa4e70ce"),
            "{finding:?}: a value in the reason"
        );
    }

    // the key the settings name must read, too
    fs::remove_file(&config).unwrap();
    fs::remove_file(&remembered).unwrap();
    fs::write(
        &apns,
        "key-id = \"K\"\nteam-id = \"T\"\nkey-file = \"key.p8\"\ntopic = \"t\"\n",
    )
    .unwrap();
    fs::write(apns.with_file_name("key.p8"), "not a key").unwrap();
    let findings = check(&settings);
    assert_eq!(
        paths(&findings),
        [apns.with_file_name("key.p8").display().to_string()]
    );
}

/// outside the sandbox: it denies making a `secrets` folder anywhere
#[test]
fn outside_a_credentials_file_that_wont_read_is_checked_quoting_no_value() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path());
    let secrets = settings.root.join(".macrospace/secrets");
    fs::create_dir_all(&secrets).unwrap();
    let credentials = secrets.join("credentials.json");
    fs::write(&credentials, r#"{"devices":"fa4e70ce"}"#).unwrap();
    let findings = check(&settings);
    assert_eq!(
        paths(&findings),
        [credentials.display().to_string()],
        "{findings:?}"
    );
    assert!(!findings[0].reason.contains("fa4e70ce"), "{findings:?}");
    assert!(
        !findings[0]
            .reason
            .contains(&credentials.display().to_string()),
        "{findings:?}: the path is not in the reason"
    );
}

#[test]
fn an_old_state_file_with_phones_is_a_finding_quoting_no_token() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path());
    for old in [
        r#"{"viewers":[],"devices":[{"token":"fa4e70ce","environment":"sandbox"}]}"#,
        r#"{"open":[],"devices":[{"token":"fa4e70ce","environment":"sandbox"}]}"#,
        r#"{"viewers":[],"devices":[{"token":"fa4e70ce","environment":"sandbox","name":"x"}]}"#,
        r#"{"viewers":[],"devices":"fa4e70ce"}"#,
    ] {
        fs::write(settings.root.join(".macrospace/harness.local.json"), old).unwrap();
        let findings = check(&settings);
        assert_eq!(findings.len(), 1, "{old}");
        assert!(!findings[0].reason.contains("fa4e70ce"), "{findings:?}");
    }
}

#[test]
fn a_finding_two_walks_see_is_listed_once() {
    let finding = || DataFinding::new("/a", "why");
    assert_eq!(once_each(vec![finding(), finding()]).len(), 1);
}

#[test]
fn the_refusal_lists_the_findings_and_points_at_the_installer_and_safe_mode() {
    let text = refusal(&[DataFinding::new("/a/meta.json", "old")]);
    assert!(text.starts_with("{\"path\":\"/a/meta.json\""));
    assert!(text.contains("fx-agents-install"));
    assert!(text.contains("safe mode"));
}
