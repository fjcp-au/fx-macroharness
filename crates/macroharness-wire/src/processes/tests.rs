use super::*;
use crate::wire::Outbound;

/// docs/protocol.md's example, "Declared processes": macs's contract, so the
/// line must be in the doc as written, and read back as these rows
const LINE: &str = r#"{"type":"processes","items":[{"name":"install-page","title":"FXIsoscope install page","microspace":"apps/isos","state":"running","pid":4711,"log":"/home/me/.local/state/fx-agents/macroharness/processes/fx-agents-0123456789abcdef/apps-isos-install-page.log"},{"name":"tunnel","microspace":"notes","state":"elsewhere","log":"/home/me/.local/state/fx-agents/macroharness/processes/fx-agents-0123456789abcdef/notes-tunnel.log"}]}"#;

fn example() -> Outbound {
    let logs = "/home/me/.local/state/fx-agents/macroharness/processes/fx-agents-0123456789abcdef";
    Outbound::Processes {
        items: vec![
            ProcessRow {
                name: "install-page".into(),
                title: Some("FXIsoscope install page".into()),
                microspace: "apps/isos".into(),
                state: ProcessState::Running,
                pid: Some(4711),
                log: format!("{logs}/apps-isos-install-page.log"),
            },
            ProcessRow {
                name: "tunnel".into(),
                title: None,
                microspace: "notes".into(),
                state: ProcessState::Elsewhere,
                pid: None,
                log: format!("{logs}/notes-tunnel.log"),
            },
        ],
    }
}

#[test]
fn the_docs_example_is_what_the_rows_make_and_reads_back() {
    assert_eq!(example().to_line(), LINE);
    let read: Outbound = serde_json::from_str(LINE).unwrap();
    assert_eq!(read, example());
}

#[test]
fn the_protocol_doc_holds_the_example() {
    let doc = include_str!("../../../../docs/protocol.md");
    assert!(doc.contains(LINE), "protocol.md lacks the processes example");
    assert!(doc.contains(&format!("`{FEATURE}`")), "protocol.md doesn't name the feature");
}

#[test]
fn every_state_round_trips_and_a_new_one_reads_as_unknown() {
    for (state, name) in [
        (ProcessState::Running, "running"),
        (ProcessState::Restarting, "restarting"),
        (ProcessState::Failed, "failed"),
        (ProcessState::Elsewhere, "elsewhere"),
        (ProcessState::Stopped, "stopped"),
    ] {
        assert_eq!(serde_json::to_value(state).unwrap(), name);
        assert_eq!(serde_json::from_value::<ProcessState>(name.into()).unwrap(), state);
    }
    let state: ProcessState = serde_json::from_value("paused".into()).unwrap();
    assert_eq!(state, ProcessState::Unknown);
}
