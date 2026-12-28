use super::*;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn chain() -> Chain {
    Chain { python: "/py/python3".into(), rules: "[]".into(), env: "{}".into(), env_lists: "{}".into(), refusals: Vec::new() }
}

fn host() -> Args {
    parse(&strings(&["--microspace", "/ms", "--", "/ms/.microspace/safe-scripts/_w.py", "one", "--two"])).unwrap()
}

fn sandboxed() -> Args {
    parse(&strings(&["--microspace", "/ms", "--toolbox", "/bin/tb", "--sandboxed", "--links", "[]", "--", "/s.py", "one"])).unwrap()
}

#[test]
fn a_host_command_line_is_read() {
    let args = host();

    assert_eq!(args.microspace, "/ms");
    assert_eq!(args.script, "/ms/.microspace/safe-scripts/_w.py");
    assert_eq!(args.script_args, strings(&["one", "--two"]));
    assert!(!args.sandboxed);
}

#[test]
fn a_host_process_runs_the_chains_python_isolated() {
    assert_eq!(
        command(&host(), &chain()).unwrap(),
        strings(&["/py/python3", "-I", "/ms/.microspace/safe-scripts/_w.py", "one", "--two"])
    );
}

#[test]
fn a_sandboxed_process_runs_the_toolbox_declared_mode_with_the_chain() {
    assert_eq!(
        command(&sandboxed(), &chain()).unwrap(),
        strings(&[
            "/bin/tb", "--declared", "/s.py", "--microspace", "/ms", "--python", "/py/python3", "--rules", "[]", "--env", "{}",
            "--env-lists", "{}", "--links", "[]", "--", "one"
        ])
    );
}

#[test]
fn a_refused_chain_refuses_a_sandboxed_start_only() {
    let refused_chain = Chain { refusals: strings(&["first", "second"]), ..chain() };

    let reason = command(&sandboxed(), &refused_chain).unwrap_err();

    assert!(reason.ends_with("first\nsecond"));
    assert!(command(&host(), &refused_chain).is_ok());
}

#[test]
fn a_bad_command_line_is_refused() {
    assert!(parse(&[]).is_err());
    assert!(parse(&strings(&["--microspace", "/ms"])).is_err());
    assert!(parse(&strings(&["--microspace", "/ms", "--"])).is_err());
    assert!(parse(&strings(&["--microspace", "ms", "--", "/s.py"])).is_err());
    assert!(parse(&strings(&["--microspace", "/ms", "--", "s.py"])).is_err());
    assert!(parse(&strings(&["--microspace", "/ms", "--sandboxed", "--", "/s.py"])).is_err());
    assert!(parse(&strings(&["--microspace", "/ms", "--links", "[]", "--", "/s.py"])).is_err());
    assert!(parse(&strings(&["--microspace", "/ms", "--bogus", "--", "/s.py"])).is_err());
    assert!(parse(&strings(&["--microspace"])).is_err());
}

/// one test, for the state the chain reads is the process's: the frozen root and `XDG_CONFIG_HOME`
#[test]
fn the_chain_comes_from_the_user_tier_or_says_why() {
    let dir = std::env::temp_dir().join(format!("maha-launch-{}", std::process::id()));
    let user = dir.join("config").join("fx-agents");
    let root = dir.join("ms");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    // the test's own, empty macrospace: the chain looks for the nearest folder above the root that holds a `.macrospace/`,
    // and the folder is under the repo (the sandbox refuses the system temp folder), so without it the walk reaches the
    // real macrospace's files
    std::fs::create_dir_all(dir.join(".macrospace")).unwrap();
    std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
    freeze_microspace(Some(&root.to_string_lossy()));
    let python = dir.join("bin").join("python3");
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, "#!/bin/sh\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let header = "format = \"fx-microspace-config\"\nversion = 2\n";
    let write = |text: &str| {
        std::fs::write(user.join("microspace.local.toml"), format!("{header}{text}")).unwrap()
    };

    write(&format!("[toolbox]\npython-path = \"{}\"\n", python.display()));
    let chain = load(&root).expect("a chain with a python-path loads");
    let real = std::fs::canonicalize(&python).unwrap();
    assert_eq!(chain.python, real.to_string_lossy());

    // not a chain with no python-path: with none named, the loader finds a python on this machine (here, uv's), so
    // whether that fails depends on the machine
    write(&format!("[toolbox]\npython-path = \"{}\"\n", dir.join("bin").join("missing").display()));
    let reason = load(&root).expect_err("a python-path that is no program fails the start");
    assert!(reason.contains("missing"), "{reason}");

    write("[toolbox\npython-path = ");
    let reason = load(&root).expect_err("a file that won't parse fails the start");
    assert!(reason.contains("does not load"), "{reason}");

    // 122607: a microspace's own `config.toml` with a `[level] packages` list (arch's, since the wows' switch-over) loads:
    // microharness-config before v3.114.1 refused the table, so every declared launch died on it
    write(&format!("[toolbox]\npython-path = \"{}\"\n", python.display()));
    let package = dir.join("board");
    std::fs::create_dir_all(&package).unwrap();
    let dotdir = root.join(".microspace");
    std::fs::create_dir_all(&dotdir).unwrap();
    std::fs::write(dotdir.join("config.toml"), format!("{header}[level]\npackages = [{:?}]\n", package.display().to_string())).unwrap();
    let chain = load(&root).expect("a microspace config.toml with a [level] table loads");
    assert_eq!(chain.python, real.to_string_lossy());

    std::fs::remove_dir_all(&dir).unwrap();
}
