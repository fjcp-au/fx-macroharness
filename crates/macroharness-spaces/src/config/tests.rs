use super::*;

const HEADER: &str = "format  = \"fx-macrospace-config\"\nversion = 2\n";

/// a user config folder and a macrospace root, both temporary
struct Dirs {
    user: tempfile::TempDir,
    root: tempfile::TempDir,
}

impl Dirs {
    fn new() -> Self {
        let dirs = Self {
            user: tempfile::tempdir().unwrap(),
            root: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(macrospace_dir(dirs.root.path())).unwrap();
        dirs
    }

    fn user_file(&self, name: &str, text: &str) {
        fs::write(self.user.path().join(name), text).unwrap();
    }

    fn space_file(&self, name: &str, text: &str) -> PathBuf {
        let path = macrospace_dir(self.root.path()).join(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn load(&self) -> Result<Config, String> {
        load_for(self.user.path(), Some(self.root.path()))
    }
}

#[test]
fn no_files_say_nothing() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load(), Ok(Config::default()));
    assert_eq!(load_for(dirs.user.path(), None), Ok(Config::default()));
}

#[test]
fn the_window_colour_is_passed_on_as_written_and_never_checked() {
    let dirs = Dirs::new();
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroscope]\ncolor = \"#0050FF\"\nshare-port = 7000\n"),
    );
    assert_eq!(dirs.load().unwrap().color.as_deref(), Some("#0050FF"));
    // the narrower file wins, whatever macroscope will make of it
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroscope]\ncolor = \"no-such\"\n"),
    );
    assert_eq!(dirs.load().unwrap().color.as_deref(), Some("no-such"));
    // not a string: macroscope's to warn of, none to the harness, and no error
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroscope]\ncolor = 3\n"),
    );
    assert_eq!(dirs.load().unwrap().color, None);
    dirs.space_file("config.local.toml", &format!("{HEADER}macroscope = 1\n"));
    assert_eq!(dirs.load().unwrap().color.as_deref(), Some("#0050FF"));
}

#[test]
fn a_none_pin_and_the_default_colour_are_passed_on_as_written() {
    let dirs = Dirs::new();
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroscope]\nagent-color-default = \"none\"\n[macroscope.agent-colors]\n\"2026-11-05-100000+1100\" = \"none\"\n"),
    );
    let config = dirs.load().unwrap();
    assert_eq!(config.agent_color_default.as_deref(), Some("none"));
    assert_eq!(config.agent_colors["2026-11-05-100000+1100"], "none");
    // a narrower file wins
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroscope]\nagent-color-default = \"auto\"\n"),
    );
    assert_eq!(dirs.load().unwrap().agent_color_default.as_deref(), Some("auto"));
    // a value that is not a string reads as unset; `macroscope = 1` keeps it
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroscope]\nagent-color-default = 3\n"),
    );
    assert_eq!(dirs.load().unwrap().agent_color_default, None);
    dirs.space_file("config.local.toml", &format!("{HEADER}macroscope = 1\n"));
    assert_eq!(dirs.load().unwrap().agent_color_default.as_deref(), Some("none"));
    // none written: none
    assert_eq!(Dirs::new().load().unwrap().agent_color_default, None);
}

#[test]
fn the_agents_pinned_colours_are_passed_on_as_written_key_by_key() {
    let dirs = Dirs::new();
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroscope.agent-colors]\n\"2026-11-05-100000+1100\" = \"teal\"\n\"2026-11-06-090000+1100\" = \"no-such\"\n"),
    );
    let pins = dirs.load().unwrap().agent_colors;
    assert_eq!(pins.len(), 2);
    assert_eq!(pins["2026-11-06-090000+1100"], "no-such", "never checked");
    // a narrower file wins per key, and a value that is not a string is left out
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroscope.agent-colors]\n\"2026-11-05-100000+1100\" = \"navy\"\n\"2026-11-07-090000+1100\" = 3\n"),
    );
    let pins = dirs.load().unwrap().agent_colors;
    assert_eq!(pins["2026-11-05-100000+1100"], "navy");
    assert_eq!(pins["2026-11-06-090000+1100"], "no-such");
    assert!(!pins.contains_key("2026-11-07-090000+1100"));
    // none written: none
    assert!(Dirs::new().load().unwrap().agent_colors.is_empty());
}

#[test]
fn the_files_layer_broadest_first_the_narrower_winning() {
    let dirs = Dirs::new();
    dirs.user_file(
        "macrospace.toml",
        &format!("{HEADER}exclude = [\"a\"]\n[macroharness]\nwatcher-grace = 100\nstop-timeout = 3\nidle-exit = 60\napns-config = \"/keys/apns.toml\"\n"),
    );
    dirs.user_file(
        "macrospace.local.toml",
        &format!("{HEADER}[macroharness]\nwatcher-grace = 200\n"),
    );
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}exclude = [\"b\", \"c\"]\n[macroharness]\nwatcher-grace = 300\n"),
    );
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroharness]\nstop-timeout = 5\n# another program's\n[macroscope]\nsidebar = 1\n"),
    );
    assert_eq!(
        dirs.load(),
        Ok(Config {
            exclude: Some(vec!["b".into(), "c".into()]),
            grace: Some(Duration::from_secs(300)),
            stop_timeout: Some(Duration::from_secs(5)),
            apns_config: Some("/keys/apns.toml".into()),
            tmp_sweep: None,
            idle_exit: Some(Duration::from_secs(60)),
            resume: None,
            timed_approval: None,
            auto_archive: None,
            archive_after: None,
            end_idle_after: None,
            archive_keep_days: None,
            agents_per_microspace: None,
            keep_awake: None,
            color: None,
            agent_colors: Default::default(),
            agent_color_default: None,
            log_level: None,
            mail_wait: None,
            mail_wait_low: None,
            mail_wait_low_max: None,
            mail_wait_for: BTreeMap::new(),
            pacing: Default::default(),
        })
    );
    // anonymous: the user's files alone
    assert_eq!(
        load_for(dirs.user.path(), None).unwrap().grace,
        Some(Duration::from_secs(200))
    );
}

#[test]
fn a_file_without_version_2_is_an_error_naming_it() {
    let dirs = Dirs::new();
    let path = dirs.space_file("config.toml", "format = \"fx-macrospace\"\nversion = 1\n");
    let err = dirs.load().unwrap_err();
    assert!(err.starts_with(&path.display().to_string()), "{err}");
    assert!(err.contains("isn't a macrospace config"), "{err}");

    // no header at all
    let path = dirs.space_file("config.toml", "exclude = []\n");
    assert!(dirs
        .load()
        .unwrap_err()
        .contains("no `format` or `version`"));
    fs::remove_file(path).unwrap();

    for (text, says) in [
        (
            "format = \"fx-macrospace-config\"\nversion = 3\n",
            "reads only version 2",
        ),
        ("format = \"fx-macrospace-config\"\n", "no `version`"),
        ("version = 2\n", "no `format`"),
        (
            "format = \"fx-microspace-config\"\nversion = 2\n",
            "isn't a macrospace config",
        ),
        ("not [toml", "not TOML"),
    ] {
        dirs.user_file("macrospace.local.toml", text);
        let err = dirs.load().unwrap_err();
        assert!(
            err.contains("macrospace.local.toml") && err.contains(says),
            "{text}: {err}"
        );
    }
}

#[test]
fn the_harness_section_is_checked() {
    let dirs = Dirs::new();
    for (text, says) in [
        ("[macroharness]\ngrace = 1\n", "has no key `grace`"),
        (
            "[macroharness]\nwatcher-grace = -1\n",
            "a number of seconds",
        ),
        (
            "[macroharness]\nwatcher-grace = \"1h\"\n",
            "a number of seconds",
        ),
        ("[macroharness]\napns-config = 1\n", "is a path"),
        (
            "[macroharness]\napns-config = \"keys/apns.toml\"\n",
            "is relative",
        ),
        (
            "[macroharness]\napns-config = \"$(human)/apns.toml\"\n",
            "unknown root $(human)",
        ),
        ("[macroharness]\napns-config = \"$(user\"\n", "unterminated"),
        ("macroharness = 1\n", "is a section"),
        ("exclude = \"x\"\n", "a list of patterns"),
    ] {
        dirs.user_file("macrospace.toml", &format!("{HEADER}{text}"));
        let err = dirs.load().unwrap_err();
        assert!(err.contains(says), "{text}: {err}");
    }
}

#[test]
fn apns_config_comes_from_every_file_the_narrowest_winning() {
    let dirs = Dirs::new();
    let set = |path: &str| format!("{HEADER}[macroharness]\napns-config = \"{path}\"\n");
    let files = [
        (true, "macrospace.toml"),
        (true, "macrospace.local.toml"),
        (false, "config.toml"),
        (false, "config.local.toml"),
    ];
    for (user, name) in files {
        let text = set(&format!("/keys/{name}/apns.toml"));
        if user {
            dirs.user_file(name, &text);
        } else {
            dirs.space_file(name, &text);
        }
        assert_eq!(
            dirs.load().unwrap().apns_config,
            Some(PathBuf::from(format!("/keys/{name}/apns.toml"))),
            "{name}"
        );
    }
}

#[test]
fn timed_approval_category_is_a_bool_off_unless_set() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().timed_approval, None);
    dirs.user_file(
        "macrospace.toml",
        &format!("{HEADER}[macroharness]\ntimed-approval-category = true\n"),
    );
    assert_eq!(dirs.load().unwrap().timed_approval, Some(true));
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroharness]\ntimed-approval-category = false\n"),
    );
    assert_eq!(dirs.load().unwrap().timed_approval, Some(false));
    dirs.space_file(
        "config.local.toml",
        &format!("{HEADER}[macroharness]\ntimed-approval-category = \"yes\"\n"),
    );
    let err = dirs.load().unwrap_err();
    assert!(err.contains("is true or false"), "{err}");
}

#[test]
fn the_end_idle_key_is_minutes() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().end_idle_after, None);
    dirs.user_file(
        "macrospace.toml",
        &format!("{HEADER}[macroharness]\nend-idle-after-minutes = 0\n"),
    );
    assert_eq!(dirs.load().unwrap().end_idle_after, Some(Duration::ZERO));
    dirs.user_file(
        "macrospace.toml",
        &format!("{HEADER}[macroharness]\nend-idle-after-minutes = 30\n"),
    );
    assert_eq!(dirs.load().unwrap().end_idle_after, Some(Duration::from_secs(30 * 60)));
}

#[test]
fn the_archive_keys_are_a_bool_minutes_and_days() {
    let dirs = Dirs::new();
    let loaded = dirs.load().unwrap();
    assert_eq!(
        (loaded.auto_archive, loaded.archive_after, loaded.archive_keep_days),
        (None, None, None)
    );
    dirs.user_file(
        "macrospace.toml",
        &format!(
            "{HEADER}[macroharness]\nauto-archive = false\narchive-after-minutes = 90\narchive-keep-days = 0\n"
        ),
    );
    let loaded = dirs.load().unwrap();
    assert_eq!(loaded.auto_archive, Some(false));
    assert_eq!(loaded.archive_after, Some(Duration::from_secs(90 * 60)));
    assert_eq!(loaded.archive_keep_days, Some(0));
    for (line, said) in [
        ("auto-archive = 1", "is true or false"),
        ("archive-after-minutes = -1", "whole number of minutes"),
        ("archive-keep-days = 1.5", "whole number of days"),
    ] {
        dirs.space_file(
            "config.local.toml",
            &format!("{HEADER}[macroharness]\n{line}\n"),
        );
        let err = dirs.load().unwrap_err();
        assert!(err.contains(said), "{err}");
    }
}

#[test]
fn keep_awake_takes_on_off_true_and_false_and_nothing_else() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().keep_awake, None);
    for (value, want) in [("\"on\"", true), ("\"off\"", false), ("true", true), ("false", false)] {
        dirs.space_file(
            "config.toml",
            &format!("{HEADER}[macroharness]\nkeep-awake = {value}\n"),
        );
        assert_eq!(dirs.load().unwrap().keep_awake, Some(want), "{value}");
    }
    let found = check_data(&layers(dirs.user.path(), Some(dirs.root.path())));
    assert!(found.is_empty(), "--check-data takes the key: {found:?}");
    for bad in ["\"maybe\"", "1", "0"] {
        dirs.space_file(
            "config.toml",
            &format!("{HEADER}[macroharness]\nkeep-awake = {bad}\n"),
        );
        let err = dirs.load().unwrap_err();
        assert!(err.contains("keep-awake") && err.contains("on or off"), "{err}");
    }
}

#[test]
fn the_agent_cap_is_read_from_each_layer_and_the_narrower_wins() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().agents_per_microspace, None);
    let files = [
        (true, "macrospace.toml", 3),
        (true, "macrospace.local.toml", 4),
        (false, "config.toml", 5),
        (false, "config.local.toml", 6),
    ];
    for (user, name, cap) in files {
        let text = format!("{HEADER}[macroharness]\nagents-per-microspace = {cap}\n");
        if user {
            dirs.user_file(name, &text);
        } else {
            dirs.space_file(name, &text);
        }
        assert_eq!(dirs.load().unwrap().agents_per_microspace, Some(cap), "{name}");
    }
    let found = check_data(&layers(dirs.user.path(), Some(dirs.root.path())));
    assert!(found.is_empty(), "--check-data takes the key: {found:?}");
    for bad in ["0", "-1", "1.5", "\"twelve\""] {
        dirs.space_file(
            "config.local.toml",
            &format!("{HEADER}[macroharness]\nagents-per-microspace = {bad}\n"),
        );
        let err = dirs.load().unwrap_err();
        assert!(err.contains("`agents-per-microspace` is a whole number, 1 or more"), "{err}");
    }
}

#[test]
fn the_mail_wait_is_seconds_with_its_own_by_address_the_narrower_winning() {
    let dirs = Dirs::new();
    let loaded = dirs.load().unwrap();
    assert_eq!((loaded.mail_wait, loaded.mail_wait_for.len()), (None, 0));
    assert_eq!((loaded.mail_wait_low, loaded.mail_wait_low_max), (None, None));
    dirs.user_file(
        "macrospace.toml",
        &format!(
            "{HEADER}[macroharness]\nmail-wait = 90\nmail-wait-low = 60\nmail-wait-low-max = 120\n\
             [macroharness.mail-wait-for]\n\"arch/leadarch\" = 300\n\"arch/coord-code\" = 30\n"
        ),
    );
    dirs.space_file(
        "config.toml",
        &format!(
            "{HEADER}[macroharness]\nmail-wait = 2.5\nmail-wait-low = 45\n\
             [macroharness.mail-wait-for]\n\"arch/leadarch\" = 600\n"
        ),
    );
    let loaded = dirs.load().unwrap();
    assert_eq!(loaded.mail_wait, Some(Duration::from_millis(2500)));
    assert_eq!(loaded.mail_wait_low, Some(Duration::from_secs(45)));
    assert_eq!(loaded.mail_wait_low_max, Some(Duration::from_secs(120)));
    assert_eq!(
        loaded.mail_wait_for,
        BTreeMap::from([
            ("arch/coord-code".to_owned(), Duration::from_secs(30)),
            ("arch/leadarch".to_owned(), Duration::from_secs(600)),
        ])
    );
    let found = check_data(&layers(dirs.user.path(), Some(dirs.root.path())));
    assert!(found.is_empty(), "--check-data takes the keys: {found:?}");
    for (text, says) in [
        ("mail-wait = -1", "`mail-wait` is a number of seconds"),
        ("mail-wait-low = \"90s\"", "`mail-wait-low` is a number of seconds"),
        ("mail-wait-low-max = -5", "`mail-wait-low-max` is a number of seconds"),
        ("mail-wait-for = 5", "is a section of"),
        (
            "[macroharness.mail-wait-for]\n\"leadarch\" = 5",
            "`leadarch` is not an agent's address",
        ),
        (
            "[macroharness.mail-wait-for]\n\"arch/leadarch\" = \"10m\"",
            "`mail-wait-for.arch/leadarch` is a number of seconds",
        ),
    ] {
        dirs.space_file("config.local.toml", &format!("{HEADER}[macroharness]\n{text}\n"));
        let err = dirs.load().unwrap_err();
        assert!(err.contains(says), "{text}: {err}");
    }
}

#[test]
fn tmp_sweep_takes_a_mode_at_any_level() {
    let dirs = Dirs::new();
    dirs.user_file(
        "macrospace.toml",
        &format!("{HEADER}[macroharness]\ntmp-sweep = \"dry-run\"\n"),
    );
    assert_eq!(dirs.load().unwrap().tmp_sweep, Some(Mode::DryRun));
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroharness]\ntmp-sweep = \"delete\"\n"),
    );
    assert_eq!(dirs.load().unwrap().tmp_sweep, Some(Mode::Delete));
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroharness]\ntmp-sweep = \"off\"\n"),
    );
    assert_eq!(dirs.load().unwrap().tmp_sweep, Some(Mode::Off));
    for text in ["tmp-sweep = \"yes\"", "tmp-sweep = true", "tmp-sweep = 1"] {
        dirs.space_file("config.toml", &format!("{HEADER}[macroharness]\n{text}\n"));
        let err = dirs.load().unwrap_err();
        assert!(
            err.contains("is one of off, dry-run, delete"),
            "{text}: {err}"
        );
    }
}

#[test]
fn log_level_takes_a_level_and_a_blank_one_leaves_the_broader_file_s() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().log_level, None);
    let level = |text: &str| format!("{HEADER}[macroharness]\nlog-level = {text}\n");
    dirs.user_file("macrospace.toml", &level("\"debug\""));
    assert_eq!(dirs.load().unwrap().log_level, Some(Level::Debug));
    dirs.space_file("config.toml", &level("\"Warning\""));
    assert_eq!(dirs.load().unwrap().log_level, Some(Level::Warning));
    dirs.space_file("config.toml", &level("\"  \""));
    assert_eq!(dirs.load().unwrap().log_level, Some(Level::Debug), "blank: the user's");
    dirs.space_file("config.toml", &level("\"loud\""));
    let err = dirs.load().unwrap_err();
    assert!(err.contains("config.toml") && err.contains("unknown log level `loud`"), "{err}");
    dirs.space_file("config.toml", &level("3"));
    assert!(dirs.load().unwrap_err().contains("`log-level` is a level"));
}

#[test]
fn idle_exit_takes_seconds_and_zero_is_one() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().idle_exit, None);
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroharness]\nidle-exit = 0\n"),
    );
    assert_eq!(dirs.load().unwrap().idle_exit, Some(Duration::ZERO));
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[macroharness]\nidle-exit = \"1h\"\n"),
    );
    assert!(dirs
        .load()
        .unwrap_err()
        .contains("`idle-exit` is a number of seconds"));
}

#[test]
fn a_path_starts_at_a_user_root() {
    let home = microprotocol_util::locations::home_dir();
    assert_eq!(expand("~/x/y"), Ok(home.join("x/y")));
    assert_eq!(expand("$(user)/x"), Ok(home.join("x")));
    assert_eq!(expand("$(home)"), Ok(home));
    assert_eq!(
        expand("$(user-config)/secrets/apns/apns.toml"),
        Ok(locations::config_dir().join("secrets/apns/apns.toml"))
    );
    assert_eq!(
        expand("$(user-state)/s"),
        Ok(locations::state_dir().join("s"))
    );
    assert_eq!(
        expand("$(user-cache)/c"),
        Ok(locations::cache_dir().join("c"))
    );
    assert_eq!(expand("/abs"), Ok(PathBuf::from("/abs")));
    assert!(locations::config_dir().ends_with("fx-agents"));
    // the roots that aren't the user's, retired ones, and what's no root
    for (path, says) in [
        (
            "$(macrospace)/x",
            "$(macrospace) isn't a root a user-level path",
        ),
        (
            "$(microspace-config)/x",
            "$(microspace-config) isn't a root",
        ),
        ("$/x", "$/ isn't a root"),
        ("$", "$/ isn't a root"),
        ("$(user)x", "stands alone"),
        ("x/y", "is relative"),
    ] {
        let err = expand(path).unwrap_err();
        assert!(err.contains(says), "{path}: {err}");
    }
}

#[test]
fn resume_layers_through_the_four_files_the_narrowest_winning() {
    let dirs = Dirs::new();
    let put = |which: usize, mode: &str| {
        let text = format!("{HEADER}[macroharness]\nresume = \"{mode}\"\n");
        match which {
            0 => dirs.user_file("macrospace.toml", &text),
            1 => dirs.user_file("macrospace.local.toml", &text),
            2 => {
                dirs.space_file("config.toml", &text);
            }
            _ => {
                dirs.space_file("config.local.toml", &text);
            }
        }
    };
    put(0, "off");
    assert_eq!(dirs.load().unwrap().resume, Some(Resume::Off));
    put(1, "ask");
    assert_eq!(dirs.load().unwrap().resume, Some(Resume::Ask));
    put(2, "off");
    assert_eq!(dirs.load().unwrap().resume, Some(Resume::Off));
    put(3, "auto");
    assert_eq!(dirs.load().unwrap().resume, Some(Resume::Auto));
}

#[test]
fn the_resume_option_overrides_every_file_and_the_variable() {
    let dirs = Dirs::new();
    let text = format!("{HEADER}[macroharness]\nresume = \"off\"\n");
    dirs.user_file("macrospace.toml", &text);
    dirs.user_file("macrospace.local.toml", &text);
    dirs.space_file("config.toml", &text);
    dirs.space_file("config.local.toml", &text);
    let files = dirs.load().unwrap().resume;
    assert_eq!(files, Some(Resume::Off));
    // the option wins over every file, and over the variable, even a bad one
    for env in [None, Some("auto"), Some("sometimes")] {
        assert_eq!(resume_for(Some(Resume::Ask), env, files), Ok((Resume::Ask, false)), "{env:?}");
    }
    // no option: the variable, marked deprecated, over the files
    assert_eq!(resume_for(None, Some("ask"), files), Ok((Resume::Ask, true)));
    assert!(resume_for(None, Some("sometimes"), files).unwrap_err().contains(RESUME_ENV));
    // neither: the files, else the default
    assert_eq!(resume_for(None, Some(""), files), Ok((Resume::Off, false)));
    assert_eq!(resume_for(None, None, None), Ok((Resume::Auto, false)));
}

#[test]
fn the_environment_overrides_resume_for_one_run_and_a_bad_value_is_refused() {
    assert_eq!(resume_override(None), Ok(None));
    assert_eq!(resume_override(Some("")), Ok(None));
    for (text, mode) in [
        ("auto", Resume::Auto),
        ("ask", Resume::Ask),
        ("off", Resume::Off),
    ] {
        assert_eq!(resume_override(Some(text)), Ok(Some(mode)));
    }
    let err = resume_override(Some("yes")).unwrap_err();
    assert!(
        err.contains(RESUME_ENV) && err.contains("auto, ask, off"),
        "{err}"
    );
}

#[test]
fn resume_takes_auto_ask_or_off() {
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().resume, None);
    for (text, mode) in [
        ("auto", Resume::Auto),
        ("ask", Resume::Ask),
        ("off", Resume::Off),
    ] {
        dirs.space_file(
            "config.toml",
            &format!("{HEADER}[macroharness]\nresume = \"{text}\"\n"),
        );
        assert_eq!(dirs.load().unwrap().resume, Some(mode));
        assert_eq!(mode.name(), text);
    }
    for text in ["resume = \"yes\"", "resume = true"] {
        dirs.space_file("config.toml", &format!("{HEADER}[macroharness]\n{text}\n"));
        let err = dirs.load().unwrap_err();
        assert!(err.contains("auto, ask, off"), "{text}: {err}");
    }
}

#[test]
fn pacing_reads_its_section_the_narrower_file_winning_key_by_key() {
    use microprotocol::pacing::Policy;
    let dirs = Dirs::new();
    assert_eq!(dirs.load().unwrap().pacing, Pacing::default());
    dirs.user_file(
        "macrospace.toml",
        &format!(
            "{HEADER}[pacing]\npolicy = \"finish\"\nmax_slots = 6\nreserve = 0.2\n\
             credit_per_day = 5\napi_slots = 3\ncoordinator = \"arch\"\n"
        ),
    );
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[pacing]\npolicy = \"off\"\nreserve = 0\n"),
    );
    let pacing = dirs.load().unwrap().pacing;
    assert_eq!(pacing.policy, Some(Policy::Off));
    assert_eq!(pacing.max_slots, Some(6));
    assert_eq!(pacing.reserve, Some(0.0));
    assert_eq!(pacing.credit_per_day, Some(5.0));
    assert_eq!(pacing.api_slots, Some(3));
    assert_eq!(pacing.coordinator.as_deref(), Some("arch"));
    assert_eq!(pacing.accounts, None);
}

#[test]
fn pacing_accounts_is_a_list_of_names_in_order_the_narrower_file_winning() {
    let dirs = Dirs::new();
    dirs.user_file(
        "macrospace.toml",
        &format!("{HEADER}[pacing]\naccounts = [\"work\"]\n"),
    );
    dirs.space_file(
        "config.toml",
        &format!("{HEADER}[pacing]\naccounts = [\"anthropic2\", \"anthropic\"]\n"),
    );
    let accounts = dirs.load().unwrap().pacing.accounts;
    assert_eq!(accounts, Some(vec!["anthropic2".to_owned(), "anthropic".to_owned()]));
}

#[test]
fn pacing_accounts_takes_anthropic1_and_anthropic_as_the_same_base_account() {
    use microprotocol_util::claude_accounts::stored;
    let dirs = Dirs::new();
    let mut parsed = Vec::new();
    for base in ["anthropic1", "anthropic"] {
        dirs.space_file("config.toml", &format!("{HEADER}[pacing]\naccounts = [\"anthropic2\", \"{base}\"]\n"));
        let accounts = dirs.load().unwrap().pacing.accounts.unwrap();
        parsed.push(accounts.iter().map(|name| stored(name).to_owned()).collect::<Vec<_>>());
    }
    assert_eq!(parsed[0], ["anthropic2", "default"]);
    assert_eq!(parsed[0], parsed[1]);
}

#[test]
fn the_pacing_section_is_checked() {
    let dirs = Dirs::new();
    for (text, says) in [
        ("[pacing]\nslots = 1\n", "has no key `slots`"),
        ("[pacing]\npolicy = \"fast\"\n", "`policy` is one of"),
        ("[pacing]\npolicy = 1\n", "`policy` is one of"),
        ("[pacing]\nmax_slots = 0\n", "1 or more"),
        ("[pacing]\napi_slots = 1.5\n", "1 or more"),
        ("[pacing]\nreserve = 1\n", "0 to under 1"),
        ("[pacing]\nreserve = -0.1\n", "0 to under 1"),
        ("[pacing]\ncredit_per_day = -1\n", "0 or more"),
        ("[pacing]\ncoordinator = \"\"\n", "mail address"),
        ("[pacing]\naccounts = \"work\"\n", "list of Claude account names"),
        ("[pacing]\naccounts = [\"work\", 2]\n", "list of Claude account names"),
        ("[pacing]\naccounts = [\"Work\"]\n", "not an account's name"),
        ("[pacing]\naccounts = [\"work\", \"work\"]\n", "twice"),
        ("[pacing]\naccounts = [\"default\", \"anthropic\"]\n", "twice"),
        ("[pacing]\naccounts = [\"anthropic1\", \"default\"]\n", "twice"),
        ("[pacing]\naccounts = [\"anthropic1\", \"anthropic\"]\n", "twice"),
        ("pacing = 1\n", "is a section"),
    ] {
        dirs.user_file("macrospace.toml", &format!("{HEADER}{text}"));
        let err = dirs.load().unwrap_err();
        assert!(err.contains(says), "{text}: {err}");
    }
}
