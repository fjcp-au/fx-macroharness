//! The shell link (122005): with shells on, the hub spawns each agent
//! session's MICA with a link and keeps its own end on the session; nothing
//! else gets one, and the link goes when the session does. The agent's
//! toolbox holds the shells: the watchers see each one it opens, their
//! frames and the human's lines go down the link, a shell's output ticks its
//! worker, and the link's end answers MICA's gate.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use microprotocol::ui_events::GateReply;

use super::shells::{frame, told};
use super::*;

fn linked_rig() -> Rig {
    Rig::with(|settings| settings.shells = true)
}

/// MICA's end of `fake`'s link, its read timeout set while the hub's end is
/// open: macOS refuses a socket option (EINVAL) once the other end has closed
fn link(fake: &Fake) -> Arc<UnixStream> {
    let link = fake.link.clone().expect("spawned with a shell link");
    link.set_read_timeout(Some(WAIT)).unwrap();
    link
}

/// the toolbox writes one frame up the link
fn up(link: &UnixStream, frame: Value) {
    (&*link).write_all(format!("{frame}\n").as_bytes()).unwrap();
}

/// the next frame down the link, read a byte at a time so nothing past it
/// is taken
fn down(link: &UnixStream) -> Value {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match (&*link).read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            other => panic!("a frame down the link, got {other:?} after {line:?}"),
        }
    }
    serde_json::from_slice(&line).expect("a JSON frame")
}

/// a folder session, then the toolbox's `shell-opened` for shell 1: the link
/// (MICA's end), MICA, the session
fn opened(rig: &Rig, client: &Watcher) -> (Arc<UnixStream>, Fake, String) {
    let (session, mica) = rig.folder_session(client);
    let theirs = link(&mica);
    let cwd = rig.root.path().join("ms");
    up(
        &theirs,
        json!({"type":"shell-opened","shell":"1","cwd":cwd.to_str().unwrap(),"sandboxed":true}),
    );
    assert_eq!(frame(client, "shell-size")["shell"], "1");
    assert_eq!(down(&theirs)["type"], "shell-resize");
    (theirs, mica, session)
}

#[test]
fn the_toolboxs_shell_feeds_the_watchers_and_takes_their_keys() {
    let rig = linked_rig();
    let client = rig.client();
    let (theirs, _mica, session) = opened(&rig, &client);
    assert_eq!(rig.spawned(), 1, "MICA alone: maha spawns no shell");
    // the toolbox's output reaches the watchers
    up(
        &theirs,
        json!({"type":"shell-output","shell":"1","data":b64(b"$ ")}),
    );
    assert_eq!(frame(&client, "shell-output")["data"], b64(b"$ "));
    // a watcher's keys go down the link
    client.input(
        &session,
        json!({"type":"shell-input","shell":"1","data":b64(b"q")}),
    );
    assert_eq!(
        down(&theirs),
        json!({"type":"shell-input","shell":"1","data":b64(b"q")})
    );
}

#[test]
fn a_shells_output_ticks_its_worker_alone() {
    let rig = Rig::with(|settings| {
        settings.shells = true;
        settings.output_ticks = Duration::from_millis(200);
    });
    let client = rig.client();
    let (theirs, _mica, _session) = opened(&rig, &client);
    client.settle();
    client.send(json!({"type":"list","req":"l"}));
    let Outbound::Sessions { sessions, .. } = client.next() else {
        panic!("not the list")
    };
    let summary = sessions[0].summary.clone().unwrap();
    let worker = summary["shells"][0]["worker"].as_str().unwrap().to_owned();
    let ticks = rig.client();
    ticks.send(json!({"type":"watch-output-ticks","req":"t1"}));
    up(
        &theirs,
        json!({"type":"shell-output","shell":"1","data":b64(b"out\n")}),
    );
    let workers = loop {
        if let Outbound::OutputTicks { workers, .. } = ticks.line() {
            if !workers.is_empty() {
                break workers;
            }
        }
    };
    assert_eq!(workers, [worker]);
}

#[test]
fn the_humans_line_runs_down_the_link_and_answers_micas_gate() {
    let rig = linked_rig();
    let client = rig.client();
    let (theirs, mica, _session) = opened(&rig, &client);
    let root = rig.root.path().join("ms");
    mica.says(prompt());
    frame(&client, "prompt");
    mica.says(json!({"type":"shell","command":"ls","shared":true,"cwd":"."}));
    let line = down(&theirs);
    assert_eq!(line["type"], "shell-line");
    assert_eq!(
        (
            &line["shell"],
            &line["command"],
            &line["origin"],
            &line["stdin"]
        ),
        (
            &json!("1"),
            &json!("ls"),
            &json!("human-shared"),
            &json!("terminal")
        )
    );
    let id = line["id"].clone();
    up(
        &theirs,
        json!({"type":"shell-command","shell":"1","id":id,"command":"ls","origin":"human-shared"}),
    );
    up(
        &theirs,
        json!({"type":"shell-output","shell":"1","data":b64(b"a.md\r\n")}),
    );
    up(
        &theirs,
        json!({"type":"shell-done","shell":"1","id":id,"status":0,"duration_ms":3,
               "cwd":root.join("docs").to_str().unwrap()}),
    );
    assert_eq!(frame(&client, "shell-done")["cwd"], "docs");
    wait_for("the answer", || !told(&mica, "shell").is_empty());
    assert_eq!(
        told(&mica, "shell")[0],
        json!({"type":"shell","command":"ls","output":"a.md\n","code":0,"cwd":"docs"})
    );
}

#[test]
fn the_links_end_answers_micas_gate_eof() {
    let rig = linked_rig();
    let client = rig.client();
    let (theirs, mica, _session) = opened(&rig, &client);
    mica.says(prompt());
    frame(&client, "prompt");
    mica.says(json!({"type":"shell","command":"sleep 9","shared":false,"cwd":"."}));
    assert_eq!(down(&theirs)["type"], "shell-line");
    theirs.shutdown(std::net::Shutdown::Both).unwrap();
    let eof = serde_json::to_string(&GateReply::Eof).unwrap();
    wait_for("the gate's eof", || mica.received().contains(&eof));
}

/// MICA's end reads EOF: the harness's end has gone
fn reads_eof(link: &UnixStream) -> bool {
    let mut byte = [0u8; 1];
    matches!((&*link).read(&mut byte), Ok(0))
}

#[test]
fn an_agent_session_gets_a_link_and_a_terminal_none() {
    let rig = linked_rig();
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    assert!(mica.link.is_some());
    let (_, shell) = start_terminal(&rig, &a, json!({}));
    assert!(shell.link.is_none());
    // nothing spawned besides MICA (a shell worker, say) is linked
    let linked = rig
        .spawner
        .spawned
        .lock()
        .unwrap()
        .iter()
        .filter(|fake| fake.link.is_some())
        .count();
    assert_eq!(linked, 1);
}

#[test]
fn with_shells_off_no_link_is_made() {
    let rig = Rig::new();
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    assert!(mica.link.is_none());
}

#[test]
fn the_link_goes_when_the_session_ends() {
    let rig = linked_rig();
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    let theirs = link(&mica);
    mica.events.exited(Some(0));
    assert!(reads_eof(&theirs));
}

#[test]
fn a_restart_gives_the_new_mica_a_link_of_its_own() {
    let rig = linked_rig();
    let a = rig.client();
    let (_, old) = rig.start(&a);
    let old_link = link(&old);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":"2026-12-03-010000+1100"}));
    old.says(json!({"type":"restart-requested"}));
    // the new MICA starts once the old one has exited
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    let new_link = link(&new);
    assert!(reads_eof(&old_link));
    // the new one's link is still held by the hub: no EOF
    new_link.set_nonblocking(true).unwrap();
    let mut byte = [0u8; 1];
    let read = (&*new_link).read(&mut byte);
    assert!(
        matches!(&read, Err(err) if err.kind() == std::io::ErrorKind::WouldBlock),
        "{read:?}"
    );
}
