//! The fenced set through the hub (`hub::fencing`): every agent launch hands
//! it to MICA in `--restart-from`, as a restart does; a change is told to
//! every agent.

use super::viewer::sent_up;
use super::*;
use microprotocol_sandbox::links;

const ONE: &str = "/fenced-test/one";

/// a user config folder whose own config declares `paths` by their path alone
fn declare(config: &std::path::Path, paths: &[&str]) {
    let mut text = String::from("format = \"fx-microspace-config\"\nversion = 2\n\n[toolbox.links]\n");
    for path in paths {
        text.push_str(&format!("\"{path}\" = {{}}\n"));
    }
    std::fs::write(config.join("microspace.local.toml"), text).unwrap();
}

/// a rig whose user config declares `paths`; every toolbox loads the links
/// itself
fn fenced_rig(config: &tempfile::TempDir, paths: &[&str]) -> Rig {
    declare(config.path(), paths);
    let folder = config.path().to_path_buf();
    let rig = Rig::with(|settings| {
        settings.user_config = folder;
    });
    rig.probe.set(Some(&[
        links::TOOLBOX_FEATURE_PATH_ONLY_LINKS,
        links::TOOLBOX_FEATURE_SELF_LOADED_LINKS,
    ]));
    rig
}

/// the `harness` lines MICA was sent on its stdin
fn harness_lines(mica: &Fake) -> Vec<Value> {
    sent_up(mica)
        .into_iter()
        .filter(|line| line["type"] == "harness")
        .collect()
}

fn hello(fenced: &[&str]) -> Value {
    json!({"type":"hello","protocol":2,"version":"t","fenced_links":fenced})
}

#[test]
fn an_agent_launch_carries_the_fenced_set_in_its_handoff() {
    let config = tempfile::tempdir().unwrap();
    let rig = fenced_rig(&config, &[ONE]);
    let client = rig.client();
    let (_session, mica) = rig.start(&client);
    let handed = mica.handed_harness();
    assert_eq!(handed["type"], "harness");
    assert_eq!(handed["fenced_links"], json!([ONE]));
    assert_eq!(
        harness_lines(&mica)[0],
        handed,
        "the same line on stdin, for a MICA that reads no handoff"
    );
}

#[test]
fn an_agent_launch_carries_the_handoff_with_an_empty_set_too() {
    let rig = Rig::new();
    let client = rig.client();
    let (_session, mica) = rig.start(&client);
    let handed = mica.handed_harness();
    assert_eq!(handed["type"], "harness");
    assert!(handed.get("fenced_links").is_none(), "{handed}");
}

#[test]
fn a_change_in_the_set_is_told_to_every_agent() {
    let config = tempfile::tempdir().unwrap();
    let rig = fenced_rig(&config, &[ONE]);
    let client = rig.client();
    let (_a, first) = rig.start(&client);
    let (_b, second) = rig.start(&client);
    assert_eq!(harness_lines(&second).len(), 1, "no change at its launch");

    // the first one's MICA fences nothing of its own: the set empties
    first.says(hello(&[]));
    wait_for("the new set", || harness_lines(&second).len() == 2);
    wait_for("the new set", || harness_lines(&first).len() == 2);
    for mica in [&first, &second] {
        let told = harness_lines(mica).pop().unwrap();
        assert!(told.get("fenced_links").is_none(), "{told}");
    }

    // a hello that changes nothing tells nothing
    second.says(hello(&[ONE]));
    client.settle();
    assert_eq!(harness_lines(&second).len(), 2);
}
