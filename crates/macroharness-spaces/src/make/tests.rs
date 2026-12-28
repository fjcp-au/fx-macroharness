//! The checks over temporary trees, and the inits against shell-script
//! stand-ins for fx-microharness and fx-macromail.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;

/// no user-level config: the macrospace's alone
const NO_USER: &str = "/nonexistent/fx-agents";

fn plan(root: &Path, location: &str, given: Option<&str>) -> Result<Plan, String> {
    super::plan(root, Path::new(NO_USER), location, given)
}

fn folders(root: &Path, location: &str) -> Result<(String, Vec<FolderInfo>), String> {
    super::folders(root, Path::new(NO_USER), location)
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for at in [
        "code/app",
        "code/ms/.microspace",
        "code/ms/sub",
        "deep/x/.microspace",
        "half/.microspace",
        "boxed/.microbox",
        "target/app",
        "Odd Name_2",
        "done/.microspace",
        "done/.microspace/mail",
        "dotted",
    ] {
        fs::create_dir_all(dir.path().join(at)).unwrap();
    }
    fs::write(dir.path().join("file"), "").unwrap();
    fs::write(dir.path().join("dotted/.microspace"), "").unwrap();
    std::os::unix::fs::symlink(dir.path().join("code/app"), dir.path().join("alias")).unwrap();
    dir
}

#[test]
fn an_address_is_lowercased_letters_and_digits() {
    assert_eq!(address(Some("Code2"), "x").unwrap(), "code2");
    assert_eq!(address(None, "Odd Name_2").unwrap(), "oddname2");
    assert_eq!(address(None, "fx-Macroharness").unwrap(), "fxmacroharness");
    for bad in ["fx-mica", "", "é"] {
        let err = address(Some(bad), "x").unwrap_err();
        assert!(err.contains("letters and digits only"), "{err}");
    }
    let err = address(None, "__").unwrap_err();
    assert!(err.contains("no letters or digits"), "{err}");
}

#[test]
fn a_plan_for_a_plain_folder_makes_both() {
    let dir = tree();
    let plan = plan(dir.path(), "code/./app/", None).unwrap();
    assert_eq!(
        plan,
        Plan {
            location: "code/app".into(),
            dir: dir.path().join("code/app"),
            address: "app".into(),
            microspace: true,
        }
    );
    let named = self::plan(dir.path(), "Odd Name_2", Some("odd")).unwrap();
    assert_eq!(named.address, "odd");
}

#[test]
fn a_microspace_with_no_microbox_gets_its_microbox_alone() {
    let dir = tree();
    let plan = plan(dir.path(), "half", None).unwrap();
    assert!(!plan.microspace);
    assert_eq!(plan.address, "half");
}

#[test]
fn an_old_microbox_alone_is_a_plain_folder() {
    // fx-macromail 2 keeps a microspace's mail in `.microspace/mail/`: a
    // `.microbox/` left behind is nothing to the checks
    let dir = tree();
    let plan = plan(dir.path(), "boxed", None).unwrap();
    assert!(plan.microspace);
    fs::create_dir_all(dir.path().join("half/.microbox")).unwrap();
    assert!(!self::plan(dir.path(), "half", None).unwrap().microspace);
}

#[test]
fn a_plan_refuses_what_could_never_be_listed() {
    let dir = tree();
    let refused = |location: &str| plan(dir.path(), location, None).unwrap_err();
    assert_eq!(refused("."), "the macrospace root can't be a microspace");
    assert_eq!(refused("a/.."), "the macrospace root can't be a microspace");
    assert!(refused("../x").contains("not a folder within the macrospace"));
    assert!(refused("/tmp").contains("not a folder within the macrospace"));
    assert_eq!(refused("missing"), "missing doesn't exist");
    assert_eq!(refused("file"), "file isn't a folder");
    assert_eq!(
        refused("alias"),
        "alias is a symlink: name the folder itself"
    );
    assert!(refused("target/app").starts_with("target is excluded"));
    assert!(refused(".hidden").starts_with(".hidden is excluded"));
    assert_eq!(
        refused("code/ms/sub"),
        "code/ms/sub is inside the microspace code/ms: a microspace holds no other"
    );
    assert_eq!(
        refused("code"),
        "code holds the microspace code/ms: a microspace holds no other"
    );
    assert_eq!(
        refused("deep"),
        "deep holds the microspace deep/x: a microspace holds no other"
    );
    assert_eq!(refused("done"), "done is a microspace already");
    assert!(refused("dotted").contains("has a .microspace that isn't a folder"));
    let err = plan(dir.path(), "code/app", Some("fx-app")).unwrap_err();
    assert!(err.contains("letters and digits only"), "{err}");
}

fn listed(root: &Path, location: &str) -> (String, Vec<(String, String, Option<String>)>) {
    let (here, folders) = folders(root, location).unwrap();
    let folders = folders
        .into_iter()
        .map(|folder| {
            assert_eq!(folder.eligible, folder.reason.is_none(), "{folder:?}");
            (folder.name, folder.location, folder.reason)
        })
        .collect();
    (here, folders)
}

fn ok(name: &str, location: &str) -> (String, String, Option<String>) {
    (name.into(), location.into(), None)
}

fn not(name: &str, location: &str, reason: &str) -> (String, String, Option<String>) {
    (name.into(), location.into(), Some(reason.into()))
}

#[test]
fn the_roots_folders_are_marked_as_make_microspace_would_take_them() {
    let dir = tree();
    let (here, folders) = listed(dir.path(), "");
    assert_eq!(here, ".");
    assert_eq!(
        folders,
        [
            ok("Odd Name_2", "Odd Name_2"),
            ok("boxed", "boxed"),
            not(
                "code",
                "code",
                "code holds the microspace code/ms: a microspace holds no other"
            ),
            not(
                "deep",
                "deep",
                "deep holds the microspace deep/x: a microspace holds no other"
            ),
            not("done", "done", "done is a microspace already"),
            not(
                "dotted",
                "dotted",
                "dotted has a .microspace that isn't a folder"
            ),
            // half made: make-microspace finishes it
            ok("half", "half"),
        ]
    );
    assert_eq!(listed(dir.path(), "./").1, folders);
}

#[test]
fn a_folder_holding_microspaces_is_browsed_into() {
    let dir = tree();
    let (here, folders) = listed(dir.path(), "code/");
    assert_eq!(here, "code");
    assert_eq!(folders, [ok("app", "code/app"), ok("ms", "code/ms")]);
}

#[test]
fn everything_in_a_microspace_is_inside_it() {
    let dir = tree();
    fs::create_dir_all(dir.path().join("deep/x/y/z")).unwrap();
    let inside = "a microspace holds no other";
    assert_eq!(
        listed(dir.path(), "deep/x").1,
        [not(
            "y",
            "deep/x/y",
            &format!("deep/x/y is inside the microspace deep/x: {inside}")
        )]
    );
    assert_eq!(
        listed(dir.path(), "deep/x/y").1,
        [not(
            "z",
            "deep/x/y/z",
            &format!("deep/x/y/z is inside the microspace deep/x: {inside}")
        )]
    );
}

#[test]
fn dot_folders_symlinks_and_excluded_ones_are_never_listed() {
    let dir = tree();
    fs::create_dir_all(dir.path().join(".macrospace")).unwrap();
    // `.*` no longer excluded: a dot-folder is left out all the same
    fs::write(
        dir.path().join(".macrospace/config.toml"),
        "format = \"fx-macrospace-config\"\nversion = 2\nexclude = [\"deep\"]\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join(".hidden")).unwrap();
    let names: Vec<String> = listed(dir.path(), ".")
        .1
        .into_iter()
        .map(|(name, ..)| name)
        .collect();
    assert_eq!(
        names,
        [
            "Odd Name_2",
            "boxed",
            "code",
            "done",
            "dotted",
            "half",
            "target"
        ]
    );
}

#[test]
fn a_location_that_cant_be_browsed_is_refused() {
    let dir = tree();
    let refused = |location: &str| folders(dir.path(), location).unwrap_err();
    assert_eq!(refused("file"), "file isn't a folder");
    assert_eq!(refused("missing"), "missing doesn't exist");
    assert_eq!(
        refused("alias"),
        "alias is a symlink: name the folder itself"
    );
    assert!(refused("target").starts_with("target is excluded"));
    assert!(refused("../x").contains("not a folder within the macrospace"));
}

/// stand-ins: the MICA one makes `.microspace/` (or fails in a folder
/// named `failmica`); the macromail one lists `maha` and `taken` as used,
/// makes `.microspace/mail/` with the address in a file, and fails for
/// `nobox`
fn fakes(dir: &Path) -> (String, String) {
    let mica = dir.join("fake-mica");
    fs::write(
        &mica,
        "#!/bin/sh\n[ \"$1 $2\" = '--init microspace' ] || exit 9\n\
         case \"$PWD\" in */failmica) echo 'no templates' >&2; exit 1 ;; esac\n\
         mkdir .microspace\n",
    )
    .unwrap();
    let macromail = dir.join("fake-macromail");
    fs::write(
        &macromail,
        "#!/bin/sh\ncase \"$1\" in\n\
         addresses) printf 'maha  /x/fx-macroharness\\ntaken /x/y\\n' ;;\n\
         init) [ \"$5\" = nobox ] && { echo 'refused' >&2; exit 1; }\n\
         mkdir .microspace/mail && echo \"$5\" > .microspace/mail/address ;;\n\
         *) exit 9 ;;\nesac\n",
    )
    .unwrap();
    for script in [&mica, &macromail] {
        fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    (mica.display().to_string(), macromail.display().to_string())
}

fn planned(root: &Path, location: &str, address: &str) -> Plan {
    plan(root, location, Some(address)).unwrap()
}

#[test]
fn the_inits_run_in_the_folder() {
    let dir = tree();
    let (mica, macromail) = fakes(dir.path());
    let plan = planned(dir.path(), "code/app", "app");
    run(&mica, &macromail, dir.path(), &plan).unwrap();
    let app = dir.path().join("code/app");
    assert!(app.join(".microspace").is_dir());
    assert_eq!(
        fs::read_to_string(app.join(".microspace/mail/address")).unwrap(),
        "app\n"
    );

    // a half-made one: the microbox alone (the stand-in's mkdir would fail)
    let plan = planned(dir.path(), "half", "half");
    run(&mica, &macromail, dir.path(), &plan).unwrap();
    assert!(dir.path().join("half/.microspace/mail").is_dir());
}

#[test]
fn a_taken_address_runs_nothing() {
    let dir = tree();
    let (mica, macromail) = fakes(dir.path());
    let plan = planned(dir.path(), "code/app", "taken");
    let failure = run(&mica, &macromail, dir.path(), &plan).unwrap_err();
    assert_eq!(
        failure,
        Failure {
            message: "the address taken is taken already, by /x/y: give another".into(),
            changed: false
        }
    );
    assert!(!dir.path().join("code/app/.microspace").exists());
}

#[test]
fn a_failed_init_says_what_it_left() {
    let dir = tree();
    let (mica, macromail) = fakes(dir.path());
    fs::create_dir_all(dir.path().join("failmica")).unwrap();
    let plan = planned(dir.path(), "failmica", "f");
    let failure = run(&mica, &macromail, dir.path(), &plan).unwrap_err();
    assert!(!failure.changed);
    assert!(
        failure.message.contains("--init microspace failed"),
        "{}",
        failure.message
    );
    assert!(
        failure.message.contains("no templates"),
        "{}",
        failure.message
    );

    let plan = planned(dir.path(), "code/app", "nobox");
    let failure = run(&mica, &macromail, dir.path(), &plan).unwrap_err();
    assert!(failure.changed);
    assert!(
        failure
            .message
            .starts_with("code/app is a microspace, but its microbox wasn't made"),
        "{}",
        failure.message
    );
    assert!(failure.message.contains("refused"), "{}", failure.message);

    let plan = planned(dir.path(), "Odd Name_2", "odd");
    let failure = run("/nonexistent/mica", &macromail, dir.path(), &plan).unwrap_err();
    assert!(failure.message.starts_with("can't run /nonexistent/mica"));
    let failure = run(&mica, "/nonexistent/mm", dir.path(), &plan).unwrap_err();
    assert!(failure.message.starts_with("can't run /nonexistent/mm"));
}

#[test]
fn the_command_maker_runs_off_the_callers_thread() {
    let dir = tree();
    let (mica, macromail) = fakes(dir.path());
    let mut maker = CommandMaker {
        mica,
        macromail,
        root: dir.path().to_path_buf(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    maker.make(
        planned(dir.path(), "code/app", "app"),
        Box::new(move |result| tx.send(result).unwrap()),
    );
    let result = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(result, Ok(()));
}
