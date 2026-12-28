//! The declared processes through the hub (`hub::processes`): read as the
//! hub starts, the refused ones audited, the rest run, their rows sent to
//! each client that connects and to every client on a change, and stopped
//! when the hub shuts down. The interpreter is a stand-in, a shell script
//! that sources the script with `/bin/sh`.

use std::os::unix::fs::PermissionsExt;

use super::audit::{entries, of_kind};
use super::*;
use macroharness_sessions::declared::Timing;
use macroharness_wire::processes::{ProcessRow, ProcessState};

fn executable(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// a root whose `ms` declares `declaration`, with a reported script
/// `serve.py` that runs until it is stopped
fn root(declaration: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("ms/.microspace");
    executable(
        &config.join("reported-scripts/serve.py"),
        "while :; do sleep 0.05; done\n",
    );
    std::fs::write(config.join("services.toml"), declaration).unwrap();
    root
}

/// a rig over `root`, auditing into `log`, its processes run by the stand-in
fn rig(root: tempfile::TempDir, log: &Path) -> Rig {
    let launcher = root.path().join("ms/.microspace/test-launcher");
    executable(
        &launcher,
        "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec /bin/sh -c 'shift; f=$1; shift; . \"$f\"' sh -I \"$@\"\n",
    );
    let log = log.to_owned();
    Rig::over(root, move |settings| {
        settings.audit_dir = Some(log);
        settings.stop_timeout = Duration::from_millis(50);
        settings.launcher = launcher;
        settings.process_timing = Timing {
            grace: Duration::from_millis(500),
            ..Timing::default()
        };
    })
}

/// the next `processes` whose rows all are `state`, past anything else
fn rows_in(client: &Watcher, state: ProcessState) -> Vec<ProcessRow> {
    loop {
        if let Outbound::Processes { items } = client.next() {
            if !items.is_empty() && items.iter().all(|row| row.state == state) {
                return items;
            }
        }
    }
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[test]
fn a_declared_script_runs_its_rows_reach_the_clients_and_the_end_stops_it() {
    let log = tempfile::tempdir().unwrap();
    let rig = rig(
        root(concat!(
            "[[process]]\nname = \"server\"\ntitle = \"Test server\"\n",
            "script = \"serve.py\"\nargs = [\"8080\"]\n"
        )),
        log.path(),
    );
    let client = rig.client();
    let rows = rows_in(&client, ProcessState::Running);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "server");
    assert_eq!(rows[0].title.as_deref(), Some("Test server"));
    assert_eq!(rows[0].microspace, "ms");
    let key = macroharness_spaces::microspaces::root_key(rig.root.path());
    let logs = rig
        .root
        .path()
        .join("ms/.microspace/test-state/macroharness/processes")
        .join(key);
    assert_eq!(
        rows[0].log,
        logs.join("ms-server.log").display().to_string()
    );
    let pid = rows[0].pid.unwrap();
    assert!(alive(pid));
    // a client that connects later gets the rows at once
    let late = rig.client();
    assert_eq!(rows_in(&late, ProcessState::Running), rows);
    rig.shutdown();
    assert!(!alive(pid), "the harness's end stopped it");
    let harness = of_kind(&entries(log.path()), "harness");
    let events: Vec<&str> = harness
        .iter()
        .filter_map(|entry| entry["event"].as_str())
        .filter(|event| event.starts_with("process-"))
        .collect();
    assert_eq!(events, ["process-started", "process-stopped"]);
    let started = harness
        .iter()
        .find(|entry| entry["event"] == "process-started")
        .unwrap();
    // the entry's writer is the process's folder
    assert!(started["microspace"]
        .as_str()
        .is_some_and(|dir| dir.ends_with("/ms")));
    assert_eq!(started["name"], "server");
    assert_eq!(started["pid"], pid);
}

#[test]
fn a_script_outside_the_curated_folders_is_refused_and_audited() {
    let log = tempfile::tempdir().unwrap();
    let rig = rig(
        root("[[process]]\nname = \"stray\"\nscript = \"../stray.py\"\n"),
        log.path(),
    );
    let client = rig.client();
    // nothing declared runs: no `processes` at all
    client.quiet();
    rig.shutdown();
    let refused: Vec<Value> = of_kind(&entries(log.path()), "harness")
        .into_iter()
        .filter(|entry| entry["event"] == "process-refused")
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0]["microspace"]
        .as_str()
        .is_some_and(|dir| dir.ends_with("/ms")));
    assert_eq!(refused[0]["name"], "stray");
    assert_eq!(refused[0]["script"], "../stray.py");
    assert!(refused[0]["reason"].as_str().is_some_and(|reason| !reason.is_empty()));
}

#[test]
fn an_anonymous_harness_runs_none() {
    let root = root("[[process]]\nname = \"server\"\nscript = \"serve.py\"\n");
    let folder = root.path().join("ms").canonicalize().unwrap();
    let folder = folder.display().to_string();
    let rig = Rig::over(root, move |settings| {
        settings.anonymous = true;
        settings.folders = vec![folder];
    });
    let client = rig.client();
    client.quiet();
    rig.shutdown();
}

#[test]
fn a_sandboxed_process_is_fenced_under_its_own_key() {
    assert_eq!(super::super::processes::fence_key("proj/ms", "server"), "process:proj/ms:server");
}

#[test]
fn a_remote_client_cannot_stop_or_start_a_process() {
    let log = tempfile::tempdir().unwrap();
    let rig = rig(root("[[process]]\nname = \"server\"\nscript = \"serve.py\"\n"), log.path());
    let local = rig.client();
    rows_in(&local, ProcessState::Running);
    let remote = rig.remote();
    // a remote client is sent the rows when it connects, as any client is
    rows_in(&remote, ProcessState::Running);
    for kind in ["process-stop", "process-start"] {
        remote.send(json!({"type": kind, "microspace": "ms", "name": "server"}));
        assert!(remote.error().contains("a remote client can't"));
    }
    rig.shutdown();
}

#[test]
fn an_unknown_process_is_an_error() {
    let log = tempfile::tempdir().unwrap();
    let rig = rig(root("[[process]]\nname = \"server\"\nscript = \"serve.py\"\n"), log.path());
    let client = rig.client();
    rows_in(&client, ProcessState::Running);
    for kind in ["process-stop", "process-start"] {
        client.send(json!({"type": kind, "microspace": "ms", "name": "nothing"}));
        assert!(client.error().contains("no declared process"));
    }
    client.send(json!({"type": "process-stop", "microspace": "other", "name": "server"}));
    assert!(client.error().contains("no declared process"));
    rig.shutdown();
}

#[test]
fn a_known_process_is_stopped_then_started() {
    let log = tempfile::tempdir().unwrap();
    let rig = rig(root("[[process]]\nname = \"server\"\nscript = \"serve.py\"\n"), log.path());
    let client = rig.client();
    let pid = rows_in(&client, ProcessState::Running)[0].pid.unwrap();
    client.send(json!({"type": "process-stop", "microspace": "ms", "name": "server"}));
    rows_in(&client, ProcessState::Stopped);
    assert!(!alive(pid));
    client.send(json!({"type": "process-start", "microspace": "ms", "name": "server"}));
    let started = rows_in(&client, ProcessState::Running);
    assert_ne!(started[0].pid.unwrap(), pid);
    rig.shutdown();
}
