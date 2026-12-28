use std::fs;
use std::sync::Once;

use microharness_convos::{Acquired, Lock};
use serde_json::{json, Value};

use super::*;

/// this test binary counts as a MICA, as it holds the locks itself
fn as_mica() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| lock::accept_program_prefix("macroharness_spaces-"));
}

/// a conversation `id` in a store, its meta `extra` keys over the base
fn conversation(convos: &Path, id: &str, extra: Value) -> PathBuf {
    let dir = convos.join(id);
    fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format": "mica-conversation-meta", "version": 2});
    meta.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    dir
}

fn hold(dir: &Path) -> Lock {
    as_mica();
    match Lock::acquire(dir).unwrap() {
        Acquired::Held(lock) => lock,
        Acquired::Busy => panic!("busy"),
    }
}

#[test]
fn only_a_held_agent_is_active() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    let held = conversation(
        convos,
        "2026-11-19-100000+1100-alpha",
        json!({"name": "Alpha"}),
    );
    let _lock = hold(&held);
    // not held: no lock record
    conversation(convos, "2026-11-19-110000+1100-beta", json!({}));
    let active = active_in(convos);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].stamp, "2026-11-19-100000+1100");
    assert_eq!(active[0].short, "alpha");
    assert_eq!(active[0].name.as_deref(), Some("Alpha"));
    assert_eq!(active[0].pid, i32::try_from(std::process::id()).unwrap());
}

#[test]
fn every_held_agent_is_active_and_only_a_live_file_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    let about = json!({"about": {"kind": "file", "path": "docs/a.md"}});
    let awake = conversation(convos, "2026-11-19-100000+1100-alpha", about.clone());
    let _lock = hold(&awake);
    // asleep: not held
    conversation(convos, "2026-11-19-110000+1100-beta", about);
    // an orphan, even held
    let orphan = conversation(
        convos,
        "2026-11-19-120000+1100-gamma",
        json!({"about": {"kind": "file", "path": "b.md", "orphaned": true}}),
    );
    let _orphan_lock = hold(&orphan);
    // a folder agent's
    let folder = conversation(convos, "2026-11-19-130000+1100-delta", json!({}));
    let _folder_lock = hold(&folder);
    let found = active_in(convos);
    let active: Vec<(&str, Option<&str>)> = found
        .iter()
        .map(|agent| (agent.short.as_str(), agent.file.as_deref()))
        .collect();
    assert_eq!(
        active,
        [("alpha", Some("docs/a.md")), ("gamma", None), ("delta", None)]
    );
}

#[test]
fn the_inactive_are_the_unheld_newest_first_with_their_meta() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    let _lock = hold(&conversation(convos, "2026-11-19-100000+1100-alpha", json!({})));
    conversation(
        convos,
        "2026-11-19-110000+1100-beta",
        json!({"role": "review", "starter": microprotocol::agents::STARTER_FELIX, "tier": "small"}),
    );
    conversation(
        convos,
        "2026-11-19-120000+1100-gamma",
        json!({"about": {"kind": "file", "path": "docs/a.md"}}),
    );
    let found = inactive_in(convos);
    let inactive: Vec<(&str, i32, Option<&str>)> = found
        .iter()
        .map(|agent| (agent.short.as_str(), agent.pid, agent.file.as_deref()))
        .collect();
    assert_eq!(inactive, [("gamma", 0, Some("docs/a.md")), ("beta", 0, None)]);
    assert_eq!(found[1].role, Some(Role::new("review")));
    assert_eq!(found[1].starter.as_deref(), Some(microprotocol::agents::STARTER_FELIX));
    assert_eq!(found[1].tier.as_deref(), Some("small"));
}

#[test]
fn a_lock_left_by_a_dead_pid_is_not_active() {
    let dir = tempfile::tempdir().unwrap();
    let held = conversation(dir.path(), "2026-11-19-100000+1100-alpha", json!({}));
    // a crash leaves the payload: a pid no process has
    fs::write(
        held.join("mica.lock"),
        json!({"format": "mica-conversation-lock", "pid": 2_000_000_000, "started": "x"})
            .to_string(),
    )
    .unwrap();
    assert!(active_in(dir.path()).is_empty());
}

#[test]
fn a_released_lock_is_not_active() {
    let dir = tempfile::tempdir().unwrap();
    let held = conversation(dir.path(), "2026-11-19-100000+1100-alpha", json!({}));
    hold(&held).release();
    assert!(active_in(dir.path()).is_empty());
}

#[test]
fn the_starter_and_role_come_from_the_meta() {
    let dir = tempfile::tempdir().unwrap();
    let held = conversation(
        dir.path(),
        "2026-11-19-100000+1100-alpha",
        json!({"starter": "arch/2026-11-18-090000+1100", "role": "review",
               "started": "2026-11-19 10:00:00+11:00", "provider": "anthropic", "model": "sonnet"}),
    );
    let _lock = hold(&held);
    let active = active_in(dir.path());
    assert_eq!(
        active[0].starter.as_deref(),
        Some("arch/2026-11-18-090000+1100")
    );
    assert_eq!(active[0].role, Some(Role::new("review")));
    assert_eq!(
        active[0].started.as_deref(),
        Some("2026-11-19 10:00:00+11:00")
    );
    assert_eq!(active[0].provider.as_deref(), Some("anthropic"));
    let fields = fields_in(dir.path(), "2026-11-19-100000+1100");
    assert_eq!(fields.starter, active[0].starter);
    assert_eq!(fields.role, Some(Role::new("review")));
    // a conversation with neither (its home the default), and one that isn't there
    conversation(dir.path(), "2026-11-19-110000+1100", json!({}));
    assert_eq!(
        fields_in(dir.path(), "2026-11-19-110000+1100"),
        SummaryFields {
            home: Some(".".into()),
            ..SummaryFields::default()
        }
    );
    // the tier pin and the home, read leniently
    conversation(
        dir.path(),
        "2026-11-19-120000+1100",
        json!({"tier": "small", "home": "./docs/"}),
    );
    let pinned = fields_in(dir.path(), "2026-11-19-120000+1100");
    assert_eq!(pinned.tier.as_deref(), Some("small"));
    assert_eq!(pinned.home.as_deref(), Some("docs"));
    conversation(
        dir.path(),
        "2026-11-19-130000+1100",
        json!({"tier": "", "home": "../out"}),
    );
    let odd = fields_in(dir.path(), "2026-11-19-130000+1100");
    assert_eq!((odd.tier, odd.home.as_deref()), (None, Some(".")));
    assert_eq!(
        fields_in(dir.path(), "2026-01-01-000000+1100"),
        SummaryFields::default()
    );
}

#[test]
fn the_star_comes_from_the_meta_and_only_a_true_one_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    conversation(
        dir.path(),
        "2026-11-26-100000+1100",
        json!({"starred": true}),
    );
    conversation(
        dir.path(),
        "2026-11-26-110000+1100",
        json!({"starred": false}),
    );
    conversation(
        dir.path(),
        "2026-11-26-120000+1100",
        json!({"starred": "yes"}),
    );
    let starred = fields_in(dir.path(), "2026-11-26-100000+1100");
    assert!(starred.starred);
    assert_eq!(
        serde_json::to_value(&starred).unwrap(),
        json!({"starred": true, "home": "."})
    );
    for stamp in ["2026-11-26-110000+1100", "2026-11-26-120000+1100"] {
        let fields = fields_in(dir.path(), stamp);
        assert!(!fields.starred, "{stamp}");
        assert_eq!(serde_json::to_value(&fields).unwrap(), json!({"home": "."}));
    }
}

#[test]
fn a_name_is_taken_by_its_slug() {
    let dir = tempfile::tempdir().unwrap();
    conversation(
        dir.path(),
        "2026-11-19-100000+1100-review-carplay",
        json!({"name": "Review CarPlay"}),
    );
    conversation(
        dir.path(),
        "2026-11-19-110000+1100",
        json!({"name": "Odd Job"}),
    );
    assert_eq!(name_taken(dir.path(), "review-carplay"), Some(true));
    assert_eq!(name_taken(dir.path(), "Review  CarPlay!"), Some(true));
    // a name in the meta alone counts too
    assert_eq!(name_taken(dir.path(), "odd job"), Some(true));
    assert_eq!(name_taken(dir.path(), "review-maps"), Some(false));
    // nothing to slug
    assert_eq!(name_taken(dir.path(), "  !! "), None);
}

#[test]
fn the_free_name_is_the_roles_first_free_suffix() {
    let dir = tempfile::tempdir().unwrap();
    conversation(dir.path(), "2026-11-19-100000+1100-designer", json!({}));
    conversation(dir.path(), "2026-11-19-110000+1100-designer-2", json!({}));
    // taken by its name as typed alone
    conversation(dir.path(), "2026-11-19-120000+1100", json!({"name": "Designer 3"}));
    assert_eq!(free_name(dir.path(), "designer-3").as_deref(), Some("designer-4"));
    assert_eq!(free_name(dir.path(), "Designer").as_deref(), Some("designer-4"));
    assert_eq!(free_name(dir.path(), "scout").as_deref(), Some("scout-2"));
    // digits alone are the role, not a suffix
    assert_eq!(free_name(dir.path(), "42").as_deref(), Some("42-2"));
    assert_eq!(free_name(dir.path(), "  !! "), None);
}

#[test]
fn no_free_name_when_every_suffix_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    for n in 2..=99 {
        let id = format!("2026-11-19-{:02}{:02}00+1100-job-{n}", 10 + n / 60, n % 60);
        conversation(dir.path(), &id, json!({}));
    }
    assert_eq!(free_name(dir.path(), "job"), None);
}

#[test]
fn the_starter_shows_as_its_current_address() {
    let dir = tempfile::tempdir().unwrap();
    // renamed since: its stamp is what was kept
    conversation(dir.path(), "2026-11-18-090000+1100-planner", json!({}));
    let convos_of = |code: &str| (code == "arch").then(|| dir.path().to_owned());
    assert_eq!(starter_address(microprotocol::agents::STARTER_FELIX, convos_of), microprotocol::agents::STARTER_FELIX);
    assert_eq!(
        starter_address("arch/2026-11-18-090000+1100", convos_of),
        "arch/planner"
    );
    // not a stamp, an unknown code, or a conversation that is gone: as written
    assert_eq!(starter_address("arch/planner", convos_of), "arch/planner");
    assert_eq!(
        starter_address("mama/2026-11-18-090000+1100", convos_of),
        "mama/2026-11-18-090000+1100"
    );
    assert_eq!(
        starter_address("arch/2026-01-01-000000+1100", convos_of),
        "arch/2026-01-01-000000+1100"
    );
}

#[test]
fn an_audit_address_is_the_typed_name_else_the_folder_slug_else_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    conversation(
        convos,
        "2026-11-18-090000+1100-old-slug",
        json!({"name": "Code Reviewer"}),
    );
    conversation(convos, "2026-11-18-100000+1100-planner", json!({}));
    conversation(convos, "2026-11-18-110000+1100", json!({}));
    let at = |stamp: &str| audit_address_in(convos, "miha", stamp);
    assert_eq!(at("2026-11-18-090000+1100"), "miha/code-reviewer");
    assert_eq!(at("2026-11-18-100000+1100"), "miha/planner");
    // no name at all, or a conversation that is gone: the code alone
    assert_eq!(at("2026-11-18-110000+1100"), "miha");
    assert_eq!(at("2026-01-01-000000+1100"), "miha");
}

/// a package at `rel` under `root`, its `agent.json` from `agent`, with a meta
fn package(root: &Path, rel: &str, agent: Value) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.join("conversation")).unwrap();
    fs::write(path.join("agent.json"), agent.to_string()).unwrap();
    fs::write(
        path.join("conversation/meta.json"),
        json!({"format": "mica-conversation-meta", "version": 2}).to_string(),
    )
    .unwrap();
    path.join("conversation")
}

/// 105022: the home of a package in an `agents/` folder is the folder above it
#[test]
fn a_package_in_an_agents_folder_has_the_folder_above_as_its_home() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    let (nested, top) = ("2026-11-27-100000+1100", "2026-11-27-110000+1100");
    package(
        root,
        "docs/agents/writer.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": nested, "name": "writer"}),
    );
    package(
        root,
        "agents/x.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": top, "name": "x"}),
    );
    assert_eq!(fields_in(&convos, nested).home.as_deref(), Some("docs"));
    assert_eq!(fields_in(&convos, top).home.as_deref(), Some(microprotocol_util::workdir::ROOT));
}

#[test]
fn a_packages_summary_says_its_package_and_its_folder_is_its_home() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    let stamp = "2026-11-27-100000+1100";
    package(
        root,
        "docs/writer.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": stamp, "name": "writer", "starter": "arch/comms"}),
    );
    let fields = fields_in(&convos, stamp);
    assert_eq!(fields.package.as_deref(), Some("docs/writer.agent-test"));
    assert_eq!(fields.starter.as_deref(), Some("arch/comms"));
    assert!(fields.home.as_deref().is_some_and(|home| home.ends_with("docs")), "{:?}", fields.home);
    assert!(!fields.lost && !fields.copy && !fields.clash);

    // a lost file agent says so
    let lost = "2026-11-27-110000+1100";
    package(
        root,
        "docs/gone.md.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": lost, "about": "gone.md"}),
    );
    crate::conversations::rescan_in(&convos);
    assert!(fields_in(&convos, lost).lost);
}

#[test]
fn a_packages_role_crosses_the_protocol_bridge() {
    // MICA's store reads the role with its own pin of the protocol; the
    // summary gets ours, by the role's wire form
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    let stamp = "2026-11-27-120000+1100";
    package(
        root,
        "docs/reviewer.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": stamp, "name": "reviewer",
               "starter": "arch/comms", "role": "review"}),
    );
    assert_eq!(fields_in(&convos, stamp).role, Some(Role::new("review")));
}

#[test]
fn a_packages_role_is_in_the_agent_lists_too() {
    // 001218: `list-agents` showed `other` for every package, as the role was only read for a summary
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    let stamp = "2026-11-27-130000+1100";
    package(
        root,
        "tools/rev.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": stamp, "name": "rev", "role": "code-reviewer"}),
    );
    let found = inactive_in(&convos);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].role, Some(Role::new("code-reviewer")));
}

#[test]
fn a_held_package_is_an_active_agent_named_by_its_slug() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    let stamp = "2026-11-27-120000+1100";
    let held = package(
        root,
        "tools/builder.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": stamp, "name": "builder"}),
    );
    let _lock = hold(&held);
    let active = active_in(&convos);
    assert_eq!(active.len(), 1);
    assert_eq!((active[0].stamp.as_str(), active[0].id.as_str()), (stamp, "builder"));
    assert!(folder_by_stamp(&convos, stamp).is_some());
    assert_eq!(name_taken(&convos, "Builder"), Some(true));
    assert_eq!(name_taken(&convos, "someone"), Some(false));
}

#[test]
fn a_name_taken_by_a_package_folder_the_kept_scan_lacks_is_refused_214230() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    package(
        root,
        "tools/builder.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": "2026-11-27-120000+1100", "name": "builder"}),
    );
    // the scan is kept
    assert_eq!(name_taken(&convos, "builder"), Some(true));
    // another harness makes a package beside it, after the scan
    package(
        root,
        "tools/newcomer.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": "2026-11-27-130000+1100", "name": "newcomer"}),
    );
    assert_eq!(name_taken(&convos, "newcomer"), Some(true));
    assert_eq!(name_taken(&convos, "someone"), Some(false));
}

/// 105022: a package just made in a folder's `agents/` is taken too
#[test]
fn a_name_taken_in_an_agents_folder_the_kept_scan_lacks_is_refused_105022() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let convos = root.join(".microspace/agents");
    fs::create_dir_all(&convos).unwrap();
    package(
        root,
        "builder.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": "2026-11-27-120000+1100", "name": "builder"}),
    );
    assert_eq!(name_taken(&convos, "builder"), Some(true));
    package(
        root,
        "agents/newcomer.agent-test",
        json!({"format": "fx-agent", "version": 1, "stamp": "2026-11-27-130000+1100", "name": "newcomer"}),
    );
    assert_eq!(name_taken(&convos, "newcomer"), Some(true));
}

#[test]
fn an_agent_on_a_file_is_found_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let convos = dir.path();
    conversation(
        convos,
        "2026-11-19-100000+1100-notes",
        json!({"about": {"kind": "file", "path": "docs/a.md"}}),
    );
    conversation(convos, "2026-11-19-110000+1100-alpha", json!({}));
    let stamp = |found: Option<microharness_convos::Entry>| found.map(|entry| entry.stamp);
    assert_eq!(stamp(by_name(convos, "Notes")).as_deref(), Some("2026-11-19-100000+1100"));
    assert_eq!(stamp(by_name(convos, "alpha")).as_deref(), Some("2026-11-19-110000+1100"));
    assert_eq!(stamp(by_name(convos, "")), None);
}
