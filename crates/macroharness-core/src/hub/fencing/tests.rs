//! The fenced set as one harness keeps it: the links passed at a launch, the
//! record on disk, and other launchers' records.

use std::path::Path;
use std::time::Duration;

use super::*;

const ONE: &str = "/fenced-test/one";
const TWO: &str = "/fenced-test/two";
/// declared by its target: passed to every toolbox that takes `--links`
const LINKED: &str = "/fenced-test/linked";

const PATH_ONLY: &str = links::TOOLBOX_FEATURE_PATH_ONLY_LINKS;
const SELF_LOADED: &str = links::TOOLBOX_FEATURE_SELF_LOADED_LINKS;

/// the user's own config, declaring `paths` by their path alone and
/// `LINKED` by its target
fn declare(config: &Path, paths: &[&str]) {
    let mut text = String::from("format = \"fx-microspace-config\"\nversion = 2\n\n[toolbox.links]\n");
    for path in paths {
        text.push_str(&format!("\"{path}\" = {{}}\n"));
    }
    text.push_str(&format!("\"{LINKED}\" = {{ target = \"/fenced-test/target\" }}\n"));
    std::fs::write(config.join(OWN_CONFIG), text).unwrap();
}

fn probe(features: &[&str]) -> FakeProbe {
    let probe = FakeProbe::default();
    probe.set(Some(features));
    probe
}

fn fencing(config: &Path, folder: Option<&Path>, probe: &FakeProbe, id: u32) -> Fencing {
    Fencing::new(folder.map(Path::to_path_buf), config, Path::new("/"), Duration::ZERO)
        .with_probe(Box::new(probe.clone()))
        .with_id(id)
}

fn launch(args: &[&str]) -> Launch {
    Launch {
        program: "fake-toolbox".into(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        dir: "/".into(),
        env: vec![],
        pty: None,
    }
}

/// the paths of the links a launch was passed in `--links`, sorted (the
/// suite's own left out); none without the flag
fn passed(launch: &Launch) -> Option<Vec<String>> {
    let at = launch.args.iter().position(|arg| arg == "--links")?;
    let links = links::links_from_json(&launch.args[at + 1]).unwrap();
    let mut paths: Vec<String> = links
        .into_iter()
        .map(|link| link.path)
        .filter(|path| path.starts_with("/fenced-test/"))
        .collect();
    paths.sort();
    Some(paths)
}

fn set(fencing: &Fencing) -> Vec<String> {
    let mut set = fencing.set().to_vec();
    set.sort();
    set
}

fn both() -> Vec<String> {
    vec![ONE.to_owned(), TWO.to_owned()]
}

#[test]
fn a_self_loading_toolbox_is_passed_every_path_only_entry_the_set_names() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE, TWO]);
    let mut fencing = fencing(config.path(), None, &probe(&[PATH_ONLY, SELF_LOADED]), 1);
    let fenced = fencing.fence(launch(&["--process"]), "s1+shell1");
    assert_eq!(fenced.args[0], "--process", "the launch's own args come first");
    assert_eq!(passed(&fenced).unwrap(), [LINKED, ONE, TWO]);
    assert_eq!(set(&fencing), both());
}

/// FXMacroscope starts the harness with no `MICA_MICROSPACE_ROOT`, and the
/// harness freezes no root: 1.183.0 panicked expanding a `~/` link
#[test]
fn links_load_with_no_microspace_root_in_the_environment() {
    let config = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let text = "format = \"fx-microspace-config\"\nversion = 2\n\n[toolbox.links]\n\"~/home-link\" = {}\n";
    std::fs::write(config.path().join(OWN_CONFIG), text).unwrap();
    let env: BTreeMap<String, String> = [("HOME".to_owned(), home.path().to_string_lossy().into_owned())].into();
    let mut fencing = Fencing::new(None, config.path(), root.path(), Duration::ZERO)
        .with_probe(Box::new(probe(&[PATH_ONLY, SELF_LOADED])))
        .with_environ(env);
    fencing.refresh();
    let set = set(&fencing);
    let home_name = home.path().file_name().unwrap().to_string_lossy();
    assert!(set.iter().any(|path| path.contains(home_name.as_ref()) && path.ends_with("/home-link")), "{set:?}");
}

#[test]
fn a_toolbox_that_loads_no_links_itself_fences_none_and_empties_the_set() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE, TWO]);
    let mut fencing = fencing(config.path(), None, &probe(&[PATH_ONLY]), 1);
    let fenced = fencing.fence(launch(&[]), "s1+shell1");
    assert_eq!(passed(&fenced).unwrap(), [LINKED], "only the entry by its target");
    assert!(fencing.set().is_empty());
}

#[test]
fn a_toolbox_without_path_only_links_gets_no_flag_and_fences_none() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE]);
    let none = probe(&[]);
    let mut fencing = fencing(config.path(), None, &none, 1);
    assert_eq!(fencing.fence(launch(&["--x"]), "a").args, ["--x"]);
    assert!(fencing.set().is_empty());
    // `--features` failing: unknown, so stale-safe: nothing fenced
    none.set(None);
    assert_eq!(fencing.fence(launch(&["--x"]), "b").args, ["--x"]);
    assert!(fencing.set().is_empty());
}

#[test]
fn an_unsandboxed_launch_is_left_as_it_is_and_counts_for_nothing() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE]);
    let records = tempfile::tempdir().unwrap();
    let mut fencing = fencing(config.path(), Some(records.path()), &probe(&[PATH_ONLY]), 1);
    let fenced = fencing.fence(launch(&[UNSANDBOXED_FLAG]), "s1+shell1");
    assert_eq!(fenced.args, [UNSANDBOXED_FLAG]);
    assert!(fencing.set().is_empty());
    assert!(!records.path().join("1.json").exists(), "nothing open: no record");
}

#[test]
fn a_hello_naming_less_narrows_the_set_until_its_agent_ends() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE, TWO]);
    let mut fencing = fencing(config.path(), None, &probe(&[PATH_ONLY, SELF_LOADED]), 1);
    fencing.fence(launch(&[]), "s1+shell1");
    fencing.hello("s2", vec![ONE.to_owned()]);
    assert_eq!(set(&fencing), [ONE]);
    let fenced = fencing.fence(launch(&[]), "s1+shell2");
    assert_eq!(passed(&fenced).unwrap(), [LINKED, ONE], "a path-only entry only when the set names it");
    fencing.forget("s2");
    assert_eq!(set(&fencing), both());
}

#[test]
fn the_set_counts_as_told_once_taken() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE]);
    let mut fencing = fencing(config.path(), None, &probe(&[PATH_ONLY, SELF_LOADED]), 1);
    assert_eq!(fencing.untold(), None, "nothing changed");
    fencing.fence(launch(&[]), "k");
    assert_eq!(fencing.untold(), Some(vec![ONE.to_owned()]));
    assert_eq!(fencing.untold(), None);
}

#[test]
fn the_record_is_written_before_the_launch_and_dropped_with_nothing_open() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE, TWO]);
    let records = tempfile::tempdir().unwrap();
    let folder = records.path().join("fenced");
    let poll = Duration::from_secs(2);
    let mut fencing = Fencing::new(Some(folder.clone()), config.path(), Path::new("/"), poll)
        .with_probe(Box::new(probe(&[PATH_ONLY, SELF_LOADED])))
        .with_id(7);
    assert_eq!(fencing.due(), None);
    fencing.fence(launch(&[]), "k");
    let record: Value = serde_json::from_slice(&std::fs::read(folder.join("7.json")).unwrap()).unwrap();
    let mut paths: Vec<String> = serde_json::from_value(record["paths"].clone()).unwrap();
    paths.sort();
    assert_eq!(paths, both());
    assert!(folder.join("7.lock").exists());
    assert!(fencing.due().is_some(), "read again while a record is held");
    fencing.forget("k");
    assert!(!folder.join("7.json").exists());
    assert!(!folder.join("7.lock").exists());
    assert_eq!(fencing.due(), None);
}

#[test]
fn another_live_record_leaves_out_what_it_does_not_fence() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE, TWO]);
    let records = tempfile::tempdir().unwrap();
    let mut mine = fencing(config.path(), Some(records.path()), &probe(&[PATH_ONLY, SELF_LOADED]), 1);
    let mut theirs = fencing(config.path(), Some(records.path()), &probe(&[PATH_ONLY]), 2);
    mine.fence(launch(&[]), "k");
    assert_eq!(set(&mine), both());
    theirs.fence(launch(&[]), "k");
    mine.refresh();
    assert!(mine.set().is_empty(), "the other launcher's process fences none");
    drop(theirs);
    mine.refresh();
    assert_eq!(set(&mine), both(), "its record went with it");
}

#[test]
fn a_record_whose_lock_is_free_is_swept_and_ignored() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE]);
    let records = tempfile::tempdir().unwrap();
    let folder = records.path();
    std::fs::write(folder.join("77.json"), r#"{"paths":[]}"#).unwrap();
    std::fs::write(folder.join("77.lock"), "").unwrap();
    // no lock file at all
    std::fs::write(folder.join("78.json"), r#"{"paths":[]}"#).unwrap();
    let mut fencing = fencing(config.path(), Some(folder), &probe(&[PATH_ONLY, SELF_LOADED]), 1);
    fencing.fence(launch(&[]), "k");
    assert_eq!(set(&fencing), [ONE]);
    for gone in ["77.json", "77.lock", "78.json"] {
        assert!(!folder.join(gone).exists(), "{gone} swept");
    }
}

#[test]
fn a_live_record_that_cant_be_read_empties_the_set() {
    let config = tempfile::tempdir().unwrap();
    declare(config.path(), &[ONE]);
    let records = tempfile::tempdir().unwrap();
    let mut theirs = fencing(config.path(), Some(records.path()), &probe(&[PATH_ONLY, SELF_LOADED]), 2);
    theirs.fence(launch(&[]), "k");
    std::fs::write(records.path().join("2.json"), "not a record").unwrap();
    let mut mine = fencing(config.path(), Some(records.path()), &probe(&[PATH_ONLY, SELF_LOADED]), 1);
    mine.fence(launch(&[]), "k");
    assert!(mine.set().is_empty());
    drop(theirs);
}

/// an executable shell script `name` in `dir`
fn toolbox(dir: &Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[test]
fn the_command_probe_runs_the_toolbox_and_keeps_its_answer_until_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let program = toolbox(dir.path(), "box", "echo one\necho\necho '  two '");
    let mut probe = CommandProbe::default();
    assert_eq!(probe.features(&program).unwrap(), ["one", "two"]);
    // the same file: the answer it gave, with no second run
    assert_eq!(probe.features(&program).unwrap(), ["one", "two"]);
    // a new file at the path: asked again
    std::fs::remove_file(&program).unwrap();
    toolbox(dir.path(), "box", "echo three");
    assert_eq!(probe.features(&program).unwrap(), ["three"]);
}

#[test]
fn the_command_probe_refuses_a_toolbox_that_fails_or_is_not_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut probe = CommandProbe::default();
    let failing = toolbox(dir.path(), "bad", "exit 3");
    assert!(probe.features(&failing).unwrap_err().contains("failed"));
    let missing = dir.path().join("none").display().to_string();
    assert!(probe.features(&missing).is_err());
    assert!(probe
        .features("no-such-toolbox-on-any-path")
        .unwrap_err()
        .contains("on PATH"));
    let plain = dir.path().join("plain");
    std::fs::write(&plain, "not a program").unwrap();
    let plain = plain.display().to_string();
    assert!(probe.features(&plain).unwrap_err().contains("could not run"));
}

#[test]
fn a_program_is_found_by_its_path_or_on_the_path_variable() {
    assert_eq!(resolve("/a/b"), Some(PathBuf::from("/a/b")));
    assert!(resolve("sh").is_some_and(|found| found.is_file()));
    assert_eq!(resolve("no-such-toolbox-on-any-path"), None);
}

#[test]
fn unit_tests_run_no_toolbox() {
    assert!(default_probe().features("sh").is_err());
}
