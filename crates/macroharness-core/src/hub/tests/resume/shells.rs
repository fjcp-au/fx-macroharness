//! The queue's side of the running shells (the suite's design repo's
//! `docs/2026-12-03-agent-owns-its-shells-design.md`, 122005): an agent
//! whose package lists shells is queued for them, its age the book's
//! `alive` (else its `changed`), and one not queued (a hold for itself, a
//! skip, resume off) is forgotten, so its mail still starts it; and the
//! migration at start, which
//! moves an older harness's book shells into the packages before any
//! agent starts, drops those with no package, and keeps them when the
//! toolbox's import fails, for the next start.

use std::path::PathBuf;

use microprotocol::resume::RememberedShell;
use microprotocol::shell_link::{ResumeShell, ShellsFile, FILE_VERSION, SHELLS_FILE};

use super::super::super::run_notes::RunFile;
use super::super::super::shells_import::FakeShells;
use super::*;

/// the shell a test agent left running
fn watch() -> RememberedShell {
    RememberedShell {
        label: "watch".into(),
        cwd: "/w".into(),
        command: "cargo watch".into(),
    }
}

/// a remembered agent of `ms` with the running shell in the book (an
/// older harness's)
fn with_shells(id: &str, state: AgentState, changed: String) -> RememberedAgent {
    RememberedAgent {
        shells: vec![watch()],
        ..book(id, state, changed)
    }
}

/// the packages of `ids` in `ms` under `root`, and each of `listed` with
/// the running shell in its package's `shells.json`
fn packaged(root: &Path, ids: &[&str], listed: &[&str]) {
    for id in ids {
        package(root, slug(id), id, "2026-11-19T10:00:00+11:00");
    }
    for id in listed {
        let file = ShellsFile {
            version: FILE_VERSION,
            shells: vec![ResumeShell {
                label: "watch".into(),
                cwd: "/w".into(),
                command: "cargo watch".into(),
            }],
        };
        let text = serde_json::to_string(&file).unwrap();
        std::fs::write(package_dir(root, id).join(SHELLS_FILE), text).unwrap();
    }
}

/// the slug of `id`: what follows its stamp
fn slug(id: &str) -> &str {
    &id[stamp(id).len() + 1..]
}

/// the package `package` makes for `id` under `root`
fn package_dir(root: &Path, id: &str) -> PathBuf {
    root.join("ms").join(format!("{}.agent-test", slug(id)))
}

/// a harness over a book of `agents`, stamped `alive`, with the
/// conversations `ids` (`listed` listing the shell), under `ask`, and its
/// audit trail in `log`
fn asked(
    agents: Vec<RememberedAgent>,
    (ids, listed): (&[&str], &[&str]),
    alive: Option<String>,
    log: &Path,
) -> Rig {
    resuming(agents, (ids, listed), alive, log, Resume::Ask, "")
}

/// the same, under `mode`, with `config` the microspace's config.toml
fn resuming(
    agents: Vec<RememberedAgent>,
    (ids, listed): (&[&str], &[&str]),
    alive: Option<String>,
    log: &Path,
    mode: Resume,
    config: &str,
) -> Rig {
    let root = rooted(agents, (ids, listed), alive, config);
    over_with(root, log, mode, FakeShells::default())
}

/// a macrospace root over a book of `agents`, stamped `alive`, with the
/// conversations `ids` (`listed` listing the shell) and `config`
fn rooted(
    agents: Vec<RememberedAgent>,
    (ids, listed): (&[&str], &[&str]),
    alive: Option<String>,
    config: &str,
) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
    packaged(root.path(), ids, listed);
    if !config.is_empty() {
        std::fs::write(root.path().join("ms/.microspace/config.toml"), config).unwrap();
    }
    Remembered {
        agents,
        alive,
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    root
}

/// a harness over `root`, under `mode`, with this toolbox `shells`
fn over_with(root: tempfile::TempDir, log: &Path, mode: Resume, shells: FakeShells) -> Rig {
    let dir = log.to_owned();
    Rig::assembled(
        root,
        move |settings| {
            settings.state_dir = settings.root.join("state");
            settings.resume = mode;
            settings.audit_dir = Some(dir);
            // the fakes never exit: no long wait for them at the end
            settings.stop_timeout = Duration::from_millis(100);
            settings.shutdown_timeout = Duration::from_millis(100);
        },
        Some(Box::new(FakeGauge::default())),
        None,
        Default::default(),
        shells,
    )
}

/// the `harness` `shells-dropped` entries of the audit log in `log`
fn dropped(log: &Path) -> Vec<Value> {
    audited(log, "shells-dropped")
}

/// the `harness` `chore` entries of the shells migration in `log`
fn migrations(log: &Path) -> Vec<Value> {
    audited(log, "chore")
        .into_iter()
        .filter(|entry| entry["what"] == "shells-migration")
        .collect()
}

/// the `harness` `event` entries of the audit log in `log`
fn audited(log: &Path, event: &str) -> Vec<Value> {
    microprotocol_util::audit::segments(log)
        .unwrap_or_default()
        .iter()
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect::<Vec<_>>()
        })
        .filter(|entry| entry["kind"] == "harness" && entry["event"] == event)
        .collect()
}

/// each entry's `field`, in the snapshot's order
fn each(snapshot: &Value, field: &str) -> Vec<Value> {
    snapshot["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry[field].clone())
        .collect()
}

/// the book on disk has no entry for `id`, once it is forgotten
fn book_forgot(rig: &Rig, id: &str, what: &str) {
    wait_for(what, || remembered(rig).iter().all(|entry| entry.stamp != stamp(id)));
}

/// the first session started is tabs's package
fn started_on_tabs(rig: &Rig) {
    let args = rig.fake(0).launch.args.join(" ");
    assert!(args.contains("tabs"), "started on {args}");
}

/// the temporary import files left in `ms`'s config folder
fn imports_left(rig: &Rig) -> Vec<String> {
    std::fs::read_dir(rig.root.path().join("ms/.microspace"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("shells.") && name.ends_with(".import"))
        .collect()
}

#[test]
fn an_agent_listing_shells_is_queued_for_them_keeping_another_why() {
    let log = tempfile::tempdir().unwrap();
    let rig = asked(
        vec![
            book(TABS, AgentState::Idle, ago(30)),
            book(NOTES, AgentState::Working, ago(20)),
            book(DOCS, AgentState::Idle, ago(10)),
        ],
        (&[TABS, NOTES, DOCS], &[TABS, NOTES]),
        Some(ago(60)),
        log.path(),
    );
    let (human, _) = watching(&rig);
    let snapshot = queue_where(&human, |q| states(q).len() == 2);
    // the cut first, then the one queued only for its shells; the idle one
    // with none isn't listed
    assert_eq!(stamps(&snapshot), [stamp(NOTES), stamp(TABS)]);
    assert_eq!(each(&snapshot, "why"), [json!("mid-turn"), json!("shells")]);
    assert_eq!(each(&snapshot, "shells"), [json!(["watch"]), json!(["watch"])]);
    assert_eq!(each(&snapshot, "reason"), [json!("ask"), json!("ask")]);
    // queued: not stopped, and the book holds no shells of its own
    book_has(&rig, TABS, "queued", |entry| !entry.stopped && entry.shells.is_empty());
    // nothing to migrate: the toolbox's `shells` never ran
    assert!(rig.shells.calls().is_empty());
}

#[test]
fn the_age_hold_reads_the_books_alive_not_changed() {
    // the harness down two days: a fresh cut and fresh shells are held
    let log = tempfile::tempdir().unwrap();
    let rig = asked(
        vec![
            book(TABS, AgentState::Working, ago(60)),
            book(NOTES, AgentState::Idle, ago(60)),
        ],
        (&[TABS, NOTES], &[NOTES]),
        Some(ago(2 * 86_400)),
        log.path(),
    );
    let (human, _) = watching(&rig);
    let snapshot = queue_where(&human, |q| states(q).len() == 2);
    assert_eq!(stamps(&snapshot), [stamp(TABS), stamp(NOTES)]);
    assert_eq!(each(&snapshot, "reason"), [json!("age"), json!("age")]);
    // listed once: the one with shells is forgotten, so is the cut
    book_forgot(&rig, NOTES, "the one with shells forgotten");
    book_has(&rig, TABS, "the cut forgotten", |entry| {
        entry.state == AgentState::Idle && !entry.stopped
    });

    // the harness down a minute: an old cut and shells on an agent idle
    // for ten days (past the book's forgetting) are not held for age
    let log = tempfile::tempdir().unwrap();
    let rig = asked(
        vec![
            book(TABS, AgentState::Working, ago(2 * 86_400)),
            book(NOTES, AgentState::Idle, ago(10 * 86_400)),
        ],
        (&[TABS, NOTES], &[NOTES]),
        Some(ago(60)),
        log.path(),
    );
    let (human, _) = watching(&rig);
    let snapshot = queue_where(&human, |q| states(q).len() == 2);
    assert_eq!(stamps(&snapshot), [stamp(TABS), stamp(NOTES)]);
    assert_eq!(each(&snapshot, "reason"), [json!("ask"), json!("ask")]);
}

#[test]
fn with_no_alive_the_age_hold_reads_changed() {
    // the first start after the upgrade: the book has no `alive` yet
    let log = tempfile::tempdir().unwrap();
    let rig = asked(
        vec![
            book(TABS, AgentState::Idle, ago(2 * 86_400)),
            book(NOTES, AgentState::Idle, ago(60)),
        ],
        (&[TABS, NOTES], &[TABS, NOTES]),
        None,
        log.path(),
    );
    let (human, _) = watching(&rig);
    let snapshot = queue_where(&human, |q| states(q).len() == 2);
    assert_eq!(stamps(&snapshot), [stamp(NOTES), stamp(TABS)]);
    assert_eq!(each(&snapshot, "reason"), [json!("ask"), json!("age")]);
}

#[test]
fn a_standing_agent_listing_shells_starts_whatever_its_age() {
    let log = tempfile::tempdir().unwrap();
    let rig = resuming(
        vec![book(TABS, AgentState::Idle, ago(60))],
        (&[TABS], &[TABS]),
        Some(ago(2 * 86_400)),
        log.path(),
        Resume::Auto,
        "[agents]\nstanding = [\"tabs\"]\n",
    );
    // started, as a standing agent always is: never held for age
    wait_for("the standing start", || rig.spawned() == 1);
    started_on_tabs(&rig);
    assert!(dropped(log.path()).is_empty());
}

#[test]
fn an_asleep_agent_listing_shells_comes_back_awake() {
    // queued for its shells; asleep in the last run's `live`, as an older
    // maha wrote it, it comes back awake all the same (034624)
    let log = tempfile::tempdir().unwrap();
    let root = rooted(
        vec![book(TABS, AgentState::Paused, ago(30))],
        (&[TABS], &[TABS]),
        Some(ago(60)),
        "",
    );
    std::fs::write(
        RunFile::file(root.path()),
        json!({"started":"2026-11-29 09:00:00+08:00",
               "live":[{"microspace":"ms","stamp":stamp(TABS),"asleep":true}],
               "quit_at":"2026-11-29 17:46:12+08:00"})
        .to_string(),
    )
    .unwrap();
    let rig = over_with(root, log.path(), Resume::Auto, FakeShells::default());
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["pause","unpause"]}));
    announce(&mica, TABS);
    mica.says(prompt());
    let answers = || sent_lines(&mica).iter().filter(|line| line["type"] == "pause").count();
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(answers(), 0, "left awake");
}

#[test]
fn resume_off_forgets_an_agent_listing_shells() {
    let log = tempfile::tempdir().unwrap();
    let rig = resuming(
        vec![book(TABS, AgentState::Idle, ago(30))],
        (&[TABS], &[TABS]),
        Some(ago(60)),
        log.path(),
        Resume::Off,
        "",
    );
    book_forgot(&rig, TABS, "forgotten");
    assert_eq!(rig.spawned(), 0);
    assert!(dropped(log.path()).is_empty());
}

#[test]
fn mail_still_starts_an_agent_not_resumed_for_its_shells() {
    // arch's order: not resumed loses only its shells' relaunch, never its
    // mail; the next harness finds it unstopped
    let log = tempfile::tempdir().unwrap();
    let rig = resuming(
        vec![book(TABS, AgentState::Idle, ago(30))],
        (&[TABS], &[TABS]),
        Some(ago(60)),
        log.path(),
        Resume::Off,
        "",
    );
    book_forgot(&rig, TABS, "forgotten");
    let root = rig.shutdown_keeping_root();
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    let rig = gauged_over(&FakeGauge::default(), root, |settings| {
        settings.resume = Resume::Off;
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    let a = rig.client();
    let mover = rig.mover(&a);
    // mail from long before: a stop would hold it
    rig.report(&mover, &[("20200101000000-arch-ms.md", Some(TABS))], None);
    wait_for("tabs started for its mail", || rig.spawned() == 2);
    let args = rig.fake(1).launch.args.join(" ");
    assert!(args.contains("tabs"), "started on {args}");
}

#[test]
fn a_crash_loop_listing_shells_is_kept_and_held_again_at_the_next_launch() {
    // arch's order: kept in the book, idle with its cuts, not stopped; the
    // next launch queues it for its shells and holds it again
    let mut looping = book(TABS, AgentState::Working, ago(60));
    looping.cuts = 1;
    let log = tempfile::tempdir().unwrap();
    let rig = resuming(
        vec![looping],
        (&[TABS], &[TABS]),
        Some(ago(60)),
        log.path(),
        Resume::Auto,
        "",
    );
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "crash-loop");
    book_has(&rig, TABS, "kept, idle with its cuts", |entry| {
        entry.state == AgentState::Idle && entry.cuts >= 1 && !entry.stopped
    });
    assert_eq!(rig.spawned(), 0);
    drop(human);
    let root = rig.shutdown_keeping_root();

    let log = tempfile::tempdir().unwrap();
    let rig = over_with(root, log.path(), Resume::Auto, FakeShells::default());
    let (human, _) = watching(&rig);
    let snapshot = queue_where(&human, |q| q["entries"][0]["reason"] == "crash-loop");
    assert_eq!(each(&snapshot, "why"), [json!("shells")]);
    assert_eq!(states(&snapshot), ["held"]);
    book_has(&rig, TABS, "kept again", |entry| {
        entry.state == AgentState::Idle && entry.cuts >= 1 && !entry.stopped
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.spawned(), 0, "never started by itself");
}

#[test]
fn a_crash_loop_listing_shells_held_for_age_keeps_its_cuts() {
    // the reviewer's gap: age wins over the crash loop's hold, and the entry
    // is kept by its cuts, not by the hold's reason
    let mut looping = book(TABS, AgentState::Working, ago(60));
    looping.cuts = 1;
    let log = tempfile::tempdir().unwrap();
    let rig = resuming(
        vec![looping],
        (&[TABS], &[TABS]),
        Some(ago(2 * 86_400)),
        log.path(),
        Resume::Auto,
        "",
    );
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "age");
    book_has(&rig, TABS, "kept, idle with its cuts", |entry| {
        entry.state == AgentState::Idle && entry.cuts >= 1 && !entry.stopped
    });
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_skip_forgets_an_agent_listing_shells() {
    let log = tempfile::tempdir().unwrap();
    let rig = asked(
        vec![book(TABS, AgentState::Idle, ago(30))],
        (&[TABS], &[TABS]),
        Some(ago(60)),
        log.path(),
    );
    let (human, session) = watching(&rig);
    queue_where(&human, |q| states(q).len() == 1);
    request(
        &human,
        &session,
        json!({"type":"resume-skip","microspace":"ms","stamp":stamp(TABS)}),
    );
    book_forgot(&rig, TABS, "forgotten");
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_stopped_agent_is_not_queued_for_its_shells() {
    let log = tempfile::tempdir().unwrap();
    let rig = asked(
        vec![RememberedAgent {
            stopped: true,
            ..book(TABS, AgentState::Idle, ago(30))
        }],
        (&[TABS], &[TABS]),
        Some(ago(60)),
        log.path(),
    );
    let (human, _) = watching(&rig);
    assert!(queue(&human)["entries"].as_array().unwrap().is_empty());
}

#[test]
fn the_books_shells_go_to_the_package_before_the_agent_starts() {
    // arch's order: the migration first, or the toolbox finds no shells
    let log = tempfile::tempdir().unwrap();
    let rig = resuming(
        vec![with_shells(TABS, AgentState::Idle, ago(30))],
        (&[TABS], &[]),
        Some(ago(60)),
        log.path(),
        Resume::Auto,
        "",
    );
    // idle, with no shells in its package before the import: started only
    // because the import put them there before the queue read them
    wait_for("the start", || rig.spawned() == 1);
    started_on_tabs(&rig);
    let calls = rig.shells.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (args, text) = &calls[0];
    assert_eq!(args[..2], ["import", "--package"]);
    // the root as the hub found it: maybe through a link (/var, /private/var)
    assert!(args[2].ends_with("/ms/tabs.agent-test"), "{args:?}");
    assert_eq!(args[3], "--file");
    assert!(args[4].ends_with(".import"), "{args:?}");
    let file: ShellsFile = serde_json::from_str(text.as_deref().unwrap()).unwrap();
    assert_eq!(file.version, FILE_VERSION);
    assert_eq!(file.shells.len(), 1);
    assert_eq!(file.shells[0].label, "watch");
    assert_eq!(file.shells[0].command, "cargo watch");
    assert_eq!(file.shells[0].cwd, "/w");
    // done: the book's shells cleared, the file removed, the chore audited
    book_has(&rig, TABS, "the book's shells cleared", |entry| entry.shells.is_empty());
    assert!(imports_left(&rig).is_empty(), "{:?}", imports_left(&rig));
    wait_for("the chore", || !migrations(log.path()).is_empty());
    assert_eq!(migrations(log.path())[0]["ok"], true);
    assert!(dropped(log.path()).is_empty());
}

#[test]
fn a_failed_import_keeps_the_books_shells_for_the_next_start() {
    let log = tempfile::tempdir().unwrap();
    // idle ten days, past the book's forgetting: kept for its shells
    let root = rooted(
        vec![with_shells(TABS, AgentState::Idle, ago(10 * 86_400))],
        (&[TABS], &[]),
        Some(ago(60)),
        "",
    );
    let shells = FakeShells::default();
    shells.fail("no toolbox");
    let rig = over_with(root, log.path(), Resume::Auto, shells);
    wait_for("the chore", || !migrations(log.path()).is_empty());
    let entry = &migrations(log.path())[0];
    assert_eq!(entry["ok"], false);
    assert!(entry["detail"].as_str().unwrap().contains("no toolbox"), "{entry}");
    assert!(imports_left(&rig).is_empty(), "{:?}", imports_left(&rig));
    book_has(&rig, TABS, "the book's shells kept", |entry| entry.shells == [watch()]);
    assert_eq!(rig.spawned(), 0, "nothing listed in its package");

    // the next start tries again, and goes
    let root = rig.shutdown_keeping_root();
    let rig = over_with(root, log.path(), Resume::Auto, FakeShells::default());
    wait_for("the start", || rig.spawned() == 1);
    assert_eq!(rig.shells.calls().len(), 1);
    book_has(&rig, TABS, "the book's shells cleared", |entry| entry.shells.is_empty());
}

#[test]
fn the_books_shells_with_no_package_are_dropped_with_an_audit_line() {
    let log = tempfile::tempdir().unwrap();
    // no conversation on disk: its package moved, or is gone
    let rig = asked(
        vec![with_shells(TABS, AgentState::Idle, ago(30))],
        (&[], &[]),
        Some(ago(60)),
        log.path(),
    );
    // the audit trail is written by its own thread: wait for both lines
    wait_for("the drop", || {
        dropped(log.path()).len() == 1 && !migrations(log.path()).is_empty()
    });
    let entry = &dropped(log.path())[0];
    assert_eq!(entry["agent"], stamp(TABS));
    assert_eq!(
        entry["shells"],
        json!([{"label": "watch", "command": "cargo watch"}])
    );
    assert_eq!(migrations(log.path())[0]["ok"], false);
    book_has(&rig, TABS, "the shells forgotten", |entry| entry.shells.is_empty());
    assert!(rig.shells.calls().is_empty());
    let (human, _) = watching(&rig);
    assert!(queue(&human)["entries"].as_array().unwrap().is_empty());
}

#[test]
fn an_import_file_a_stopped_harness_left_is_swept() {
    let log = tempfile::tempdir().unwrap();
    let root = rooted(
        vec![book(TABS, AgentState::Idle, ago(30))],
        (&[TABS], &[]),
        Some(ago(60)),
        "",
    );
    let left = root.path().join("ms/.microspace/shells.2026-11-05-100000+1100.import");
    std::fs::write(&left, "[]").unwrap();
    let rig = over_with(root, log.path(), Resume::Ask, FakeShells::default());
    wait_for("the sweep", || !left.exists());
    assert!(rig.shells.calls().is_empty());
}
