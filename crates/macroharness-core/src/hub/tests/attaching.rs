//! `attach-agent` and `detach-agent` (`hub::attaching`; item maha-6)

use std::path::PathBuf;

use microprotocol::packages::{AgentJson, AttachReason};

use super::*;
use macroharness_wire::wire::Reason;

const STAMP: &str = "2026-11-05-100000+1100";
const OTHER: &str = "2026-11-06-100000+1100";

/// a refusal's reason and `file_agent`
fn refusal(out: Outbound) -> (Option<Reason>, Option<String>) {
    match out {
        Outbound::Error {
            reason, file_agent, ..
        } => (reason, file_agent),
        other => panic!("not an error: {other:?}"),
    }
}

fn refused(reason: AttachReason) -> (Option<Reason>, Option<String>) {
    (Some(reason.into()), None)
}

fn ms(rig: &Rig) -> PathBuf {
    rig.root.path().join("ms")
}

/// a text file at `rel` in the microspace
fn file(rig: &Rig, rel: &str) {
    let path = ms(rig).join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "# notes\n").unwrap();
}

fn attach(a: &Watcher, agent: &str, path: &str) {
    a.send(json!({"type":"attach-agent","req":"t","location":"ms","agent":agent,"path":path}));
}

fn detach(a: &Watcher, agent: &str) {
    a.send(json!({"type":"detach-agent","req":"t","location":"ms","agent":agent}));
}

fn attached(path: &str, package: &str) -> Outbound {
    Outbound::AgentAttached(Box::new(macroharness_wire::wire::AgentAttached {
        location: "ms".into(),
        req: Some("t".into()),
        agent: STAMP.into(),
        path: path.into(),
        package: package.into(),
    }))
}

fn agent_json(package: &std::path::Path) -> AgentJson {
    serde_json::from_str(&std::fs::read_to_string(package.join("agent.json")).unwrap()).unwrap()
}

fn meta(package: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(package.join("conversation/meta.json")).unwrap())
        .unwrap()
}

#[test]
fn a_folder_agent_is_attached_beside_its_file_then_detached_to_untitled() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    file(&rig, "docs/notes.md");
    let a = rig.client();
    attach(&a, STAMP, "docs/notes.md");
    assert_eq!(a.next(), attached("docs/notes.md", "docs/notes.md.agent-test"));
    assert!(matches!(a.next(), Outbound::Conversations { req: None, .. }));
    let package = ms(&rig).join("docs/notes.md.agent-test");
    assert!(!ms(&rig).join("tabs.agent-test").exists());
    assert_eq!(agent_json(&package).about.as_deref(), Some("notes.md"));
    assert_eq!(agent_json(&package).stamp, STAMP);
    let written = meta(&package);
    assert_eq!(written["kind"], "editor");
    assert!(written.get("file_id").is_some());
    assert!(written.get("file_hash").is_some());

    // the same file again: answered, nothing changed
    attach(&a, STAMP, "docs/notes.md");
    assert_eq!(a.next(), attached("docs/notes.md", "docs/notes.md.agent-test"));
    assert!(matches!(a.next(), Outbound::Conversations { .. }));
    assert!(package.exists());

    detach(&a, STAMP);
    assert_eq!(
        a.next(),
        Outbound::AgentDetached {
            location: "ms".into(),
            req: Some("t".into()),
            agent: STAMP.into(),
            package: "docs/untitled.agent-test".into(),
        }
    );
    assert!(matches!(a.next(), Outbound::Conversations { .. }));
    let untitled = ms(&rig).join("docs/untitled.agent-test");
    assert!(!package.exists());
    assert_eq!(agent_json(&untitled).about, None);
    // named for its package, so it answers to `untitled`
    assert_eq!(agent_json(&untitled).name.as_deref(), Some("untitled"));
    assert_eq!(agent_json(&untitled).stamp, STAMP);
    let written = meta(&untitled);
    assert_eq!(written["name"], "untitled");
    for key in ["kind", "file_id", "file_hash"] {
        assert!(written.get(key).is_none(), "{key}");
    }
}

#[test]
fn an_agent_moves_to_another_file_and_a_second_detach_takes_the_next_name() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "notes.md.agent-test", STAMP);
    super::delete::package_dir(&rig, "untitled.agent-test", OTHER);
    file(&rig, "notes.md");
    file(&rig, "docs/plan.txt");
    let a = rig.client();
    attach(&a, STAMP, "docs/plan.txt");
    assert_eq!(a.next(), attached("docs/plan.txt", "docs/plan.txt.agent-test"));
    a.next();
    // the old file is left with none
    assert!(!ms(&rig).join("notes.md.agent-test").exists());
    // a folder agent answers to its folder's name, so the root's `untitled` holds that name in docs/ too
    detach(&a, STAMP);
    assert!(matches!(
        a.next(),
        Outbound::AgentDetached { ref package, .. } if package == "docs/untitled-1.agent-test"
    ));
    a.next();
    attach(&a, STAMP, "notes.md");
    a.next();
    a.next();
    detach(&a, STAMP);
    assert!(matches!(
        a.next(),
        Outbound::AgentDetached { ref package, .. } if package == "untitled-1.agent-test"
    ));
}

#[test]
fn a_detach_skips_a_name_another_agent_answers_to() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    // a folder agent answers to its folder's name
    super::delete::package_dir(&rig, "untitled.agent-test", OTHER);
    file(&rig, "docs/plan.txt");
    let a = rig.client();
    attach(&a, STAMP, "docs/plan.txt");
    assert_eq!(a.next(), attached("docs/plan.txt", "docs/plan.txt.agent-test"));
    a.next();
    // no package is named `untitled` in docs/, but the root's agent answers to it
    detach(&a, STAMP);
    let out = a.next();
    assert!(
        matches!(
            out,
            Outbound::AgentDetached { ref package, .. } if package == "docs/untitled-1.agent-test"
        ),
        "{out:?}"
    );
    let untitled = ms(&rig).join("docs/untitled-1.agent-test");
    assert_eq!(agent_json(&untitled).name.as_deref(), Some("untitled-1"));
}

#[test]
fn every_refusal_comes_with_its_reason_and_changes_nothing() {
    let rig = Rig::new();
    let package = super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    super::delete::package_dir(&rig, "notes.md.agent-test", OTHER);
    file(&rig, "notes.md");
    file(&rig, "docs/plan.txt");
    file(&rig, ".git/config");
    let a = rig.client();
    attach(&a, "2026-01-01-000000+1100", "docs/plan.txt");
    assert_eq!(refusal(a.next()), refused(AttachReason::NotFound));
    for path in ["../ms/docs/plan.txt", "/etc/hosts", ".git/config"] {
        attach(&a, STAMP, path);
        assert_eq!(refusal(a.next()), refused(AttachReason::OutsideMicrospace), "{path}");
    }
    for path in ["docs", "docs/gone.txt", ""] {
        attach(&a, STAMP, path);
        assert_eq!(refusal(a.next()), refused(AttachReason::NotAFile), "{path}");
    }
    attach(&a, STAMP, "notes.md");
    assert_eq!(
        refusal(a.next()),
        (Some(AttachReason::FileHasAgent.into()), Some(OTHER.into()))
    );
    detach(&a, STAMP);
    assert_eq!(refusal(a.next()), refused(AttachReason::NotAttached));
    {
        let _lock = hold(&package.join("conversation"));
        attach(&a, STAMP, "docs/plan.txt");
        assert_eq!(refusal(a.next()), refused(AttachReason::HeldElsewhere));
    }
    assert!(package.exists());
    assert_eq!(agent_json(&package).about, None);
}

#[test]
fn an_idle_agent_comes_down_is_renamed_and_resumes_beside_its_file() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    file(&rig, "docs/notes.md");
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    mica.says(prompt());
    a.event();
    attach(&a, STAMP, "docs/notes.md");
    assert_eq!(
        a.next(),
        Outbound::GateResolved {
            session: session.clone(),
            gate: "prompt".into(),
        }
    );
    assert!(mica.closed());
    // renamed only once the old MICA is gone
    assert!(ms(&rig).join("tabs.agent-test").exists());
    mica.events.exited(Some(0));
    assert_eq!(a.next(), attached("docs/notes.md", "docs/notes.md.agent-test"));
    assert!(matches!(a.next(), Outbound::Conversations { .. }));
    super::moving::restarted_in(&a, &session, "ms");
    assert_eq!(rig.fake(1).launch.args, ["--cwd", "docs", STAMP]);
}

#[test]
fn an_agent_at_work_is_refused_busy() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    file(&rig, "docs/notes.md");
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    attach(&a, STAMP, "docs/notes.md");
    assert_eq!(refusal(a.next()), refused(AttachReason::AgentBusy));
    assert!(!mica.closed());
    assert!(ms(&rig).join("tabs.agent-test").exists());
}

#[test]
fn a_link_at_the_end_or_on_the_way_is_outside_the_microspace() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    file(&rig, "docs/plan.txt");
    std::os::unix::fs::symlink("plan.txt", ms(&rig).join("docs/link.txt")).unwrap();
    std::os::unix::fs::symlink("docs", ms(&rig).join("linked")).unwrap();
    let a = rig.client();
    for path in ["docs/link.txt", "linked/plan.txt"] {
        attach(&a, STAMP, path);
        let Outbound::Error { message, reason, .. } = a.next() else {
            panic!("not refused: {path}")
        };
        assert_eq!(reason, Some(AttachReason::OutsideMicrospace.into()), "{path}");
        assert!(message.contains("link"), "{message}");
    }
}

#[test]
fn an_agent_of_the_old_store_is_told_to_relink_not_attach() {
    let rig = Rig::new();
    super::starting::convo(&rig, "ms", "2026-11-09-100000+1100-old", json!({}));
    file(&rig, "docs/plan.txt");
    let a = rig.client();
    attach(&a, "2026-11-09-100000+1100", "docs/plan.txt");
    let Outbound::Error { message, reason, .. } = a.next() else {
        panic!("not refused")
    };
    assert_eq!(reason, Some(AttachReason::NotFound.into()));
    assert!(message.contains("relink"), "{message}");
}
