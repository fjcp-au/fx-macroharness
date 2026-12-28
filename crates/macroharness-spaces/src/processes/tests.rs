use super::*;

/// a microspace whose `.microspace/` holds `files` (path, text)
fn microspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(DEFAULT_DOTDIR).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

const SERVER: (&str, &str) = ("reported-scripts/_server.py", "");

fn one(name: &str, script: &str) -> String {
    format!("[[process]]\nname = \"{name}\"\nscript = \"{script}\"\n")
}

#[test]
fn no_declaration_declares_nothing() {
    let dir = microspace(&[SERVER]);
    assert_eq!(read(dir.path()), Read::default());
}

#[test]
fn a_declared_script_in_the_reported_scripts_is_found_with_its_args() {
    let text = "[[process]]\nname = \"install-page\"\nscript = \"_server.py\"\nargs = [\"public\", \"8791\"]\n";
    let dir = microspace(&[SERVER, (FILE, text)]);
    let read = read(dir.path());
    assert_eq!(read.refused, vec![]);
    assert_eq!(
        read.declared,
        vec![Declared {
            name: "install-page".into(),
            title: None,
            script: dir.path().join(DEFAULT_DOTDIR).join(SERVER.0),
            args: vec!["public".into(), "8791".into()],
            sandboxed: false,
        }]
    );
}

/// 231716: a `title` is the row's label
#[test]
fn a_declared_title_is_read() {
    let text = "[[process]]\nname = \"install-page\"\ntitle = \"FXIsoscope install page\"\nscript = \"_server.py\"\n";
    let dir = microspace(&[SERVER, (FILE, text)]);
    let read = read(dir.path());
    assert_eq!(read.refused, vec![]);
    assert_eq!(read.declared[0].title.as_deref(), Some("FXIsoscope install page"));
}

#[test]
fn a_title_that_is_empty_or_not_text_is_refused() {
    let entry = |title: &str| {
        format!("[[process]]\nname = \"p\"\ntitle = {title}\nscript = \"_server.py\"\n")
    };
    for title in ["\"\"", "\"  \"", "3", "\"a\\nb\""] {
        let text = entry(title);
        let dir = microspace(&[SERVER, (FILE, &text)]);
        let read = read(dir.path());
        assert_eq!(read.declared, vec![], "{title}");
        assert!(read.refused[0].reason.contains("`title`"), "{title}");
    }
}

/// 231716: `services.toml` is the file; the old `processes.toml` is read
/// only when no services file is there
#[test]
fn the_services_file_comes_before_the_old_processes_file() {
    let (new, old) = (one("new", "_server.py"), one("old", "_server.py"));
    let dir = microspace(&[SERVER, (FILE, &new), (OLD_LOCAL_FILE, &old), (OLD_FILE, &old)]);
    let read = read(dir.path());
    let names: Vec<String> = read.declared.into_iter().map(|d| d.name).collect();
    assert_eq!(names, vec!["new"]);
    // the old files left unread are named, so the rename shows in the log
    assert_eq!(
        read.old_names,
        [
            "`processes.local.toml` ignored: `services.toml` is read",
            "`processes.toml` ignored: `services.toml` is read",
        ]
    );
}

#[test]
fn the_old_processes_file_is_read_when_no_services_file_is_there() {
    let (local, shared) = (one("local", "_server.py"), one("shared", "_server.py"));
    let dir = microspace(&[SERVER, (OLD_FILE, &shared)]);
    let read_old = read(dir.path());
    assert_eq!(read_old.declared[0].name, "shared");
    assert_eq!(
        read_old.old_names,
        ["read the old `processes.toml`: rename it `services.toml`"]
    );
    let dir = microspace(&[SERVER, (OLD_FILE, &shared), (OLD_LOCAL_FILE, &local)]);
    assert_eq!(read(dir.path()).declared[0].name, "local");
}

#[test]
fn the_services_file_alone_says_nothing_of_old_names() {
    let declaration = one("p", "_server.py");
    let dir = microspace(&[SERVER, (FILE, &declaration)]);
    assert!(read(dir.path()).old_names.is_empty());
}

#[test]
fn a_local_folder_s_script_comes_before_the_shared_one() {
    let local = ("reported-scripts.local/_server.py", "");
    let declaration = one("p", "_server.py");
    let dir = microspace(&[SERVER, local, (FILE, &declaration)]);
    let read = read(dir.path());
    assert_eq!(read.declared[0].script, dir.path().join(DEFAULT_DOTDIR).join(local.0));
}

#[test]
fn a_safe_script_may_be_declared() {
    let declaration = one("p", "_server.py");
    let dir = microspace(&[("safe-scripts/_server.py", ""), (FILE, &declaration)]);
    assert_eq!(read(dir.path()).declared.len(), 1);
}

#[test]
fn the_local_declaration_replaces_the_shared_one() {
    let (shared, local) = (one("shared", "_server.py"), one("local", "_server.py"));
    let dir = microspace(&[SERVER, (FILE, &shared), (LOCAL_FILE, &local)]);
    let names: Vec<String> = read(dir.path()).declared.into_iter().map(|d| d.name).collect();
    assert_eq!(names, vec!["local"]);
}

#[test]
fn a_local_declaration_that_won_t_parse_is_skipped_for_the_shared_one() {
    let shared = one("shared", "_server.py");
    let dir = microspace(&[SERVER, (FILE, &shared), (LOCAL_FILE, "[[process]\n")]);
    let read = read(dir.path());
    assert_eq!(read.declared[0].name, "shared");
    assert_eq!(read.unreadable.len(), 1);
    assert!(read.unreadable[0].0.ends_with(LOCAL_FILE));
}

#[test]
fn a_script_outside_the_curated_folders_is_refused() {
    let declaration = one("p", "_server.py");
    let dir = microspace(&[("scripts/_server.py", ""), (FILE, &declaration)]);
    let read = read(dir.path());
    assert_eq!(read.declared, vec![]);
    assert_eq!(read.refused[0].name, "p");
    assert!(read.refused[0].reason.contains("reported or safe scripts"));
}

#[test]
fn every_bad_entry_is_refused_and_the_good_one_still_declared() {
    let text = [
        one("good", "_server.py"),
        one("good", "_server.py"),
        one("a path", "_server.py"),
        one("up", "../_server.py"),
        one("shell", "_server.sh"),
        one("hidden", ".server.py"),
        "[[process]]\nname = \"args\"\nscript = \"_server.py\"\nargs = [1]\n".into(),
        "[[process]]\nname = \"extra\"\nscript = \"_server.py\"\ncommand = \"x\"\n".into(),
    ]
    .concat();
    let dir = microspace(&[SERVER, ("reported-scripts/_server.sh", ""), (FILE, &text)]);
    let read = read(dir.path());
    assert_eq!(read.declared.len(), 1);
    let reasons: Vec<&str> = read.refused.iter().map(|r| r.reason.as_str()).collect();
    assert_eq!(reasons.len(), 7, "{reasons:?}");
    assert!(reasons[0].contains("a second process"));
    assert!(reasons[1].contains("`name`"));
    assert!(reasons[2].contains("bare file name"));
    assert!(reasons[3].contains("`.py`"));
    assert!(reasons[4].contains("bare file name"));
    assert!(reasons[5].contains("`args`"));
    assert!(reasons[6].contains("unknown key `command`"));
}

#[test]
fn a_root_key_is_its_name_and_a_stable_hash() {
    let key = crate::microspaces::root_key(Path::new("/home/user/fx agents"));
    assert!(key.starts_with("fx-agents-"), "{key}");
    assert_eq!(key.len(), "fx-agents-".len() + 16);
}


#[test]
fn sandboxed_is_read_and_defaults_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let scripts = dir.path().join(".microspace/safe-scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("_w.py"), "").unwrap();
    let read = |extra: &str| {
        let text = format!("[[process]]\nname = \"w\"\nscript = \"_w.py\"\n{extra}");
        std::fs::write(dir.path().join(".microspace/services.toml"), text).unwrap();
        super::read(dir.path())
    };

    assert!(!read("").declared[0].sandboxed);
    assert!(read("sandboxed = true\n").declared[0].sandboxed);
    assert!(!read("sandboxed = false\n").declared[0].sandboxed);
    assert!(read("sandboxed = \"yes\"\n").refused[0].reason.contains("`sandboxed`"));
}

/// 122607: a script that lives in a level package's `safe-scripts/` runs, and
/// the microspace's own copy wins
#[test]
fn a_script_in_a_level_package_is_found() {
    let pkg = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg.path().join("safe-scripts")).unwrap();
    std::fs::write(pkg.path().join("safe-scripts/_loop.py"), "").unwrap();
    std::fs::write(pkg.path().join("safe-scripts/_server.py"), "").unwrap();
    let text = format!("{}{}", one("a", "_loop.py"), one("b", "_server.py"));
    let dir = microspace(&[SERVER, (FILE, &text)]);
    let packages = vec![pkg.path().to_path_buf()];
    let got = read_with_packages(dir.path(), &packages);
    assert_eq!(got.refused, vec![]);
    assert_eq!(got.declared[0].script, pkg.path().join("safe-scripts/_loop.py"));
    assert_eq!(got.declared[1].script, dir.path().join(DEFAULT_DOTDIR).join(SERVER.0));
    assert_eq!(read(dir.path()).refused.len(), 1, "without the package it is refused");
}

/// 122607: the packages come from `[level] packages` of the levels' config
#[test]
fn the_level_packages_come_from_the_config_files() {
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().join("pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    let micro = tmp.path().join("ms");
    std::fs::create_dir_all(micro.join(DEFAULT_DOTDIR)).unwrap();
    std::fs::write(
        micro.join(DEFAULT_DOTDIR).join("config.toml"),
        format!("[level]\npackages = [\"{}\"]\n", pkg.display()),
    )
    .unwrap();
    let user = tmp.path().join("user");
    std::fs::create_dir_all(&user).unwrap();
    assert_eq!(package_folders(&user, None, &micro).unwrap(), vec![pkg]);
}
