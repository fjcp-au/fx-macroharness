//! Real `/bin/sh`s on real PTYs: outside the sandbox (`outside_` names, the
//! nextest profile `outside`), as MICA's sandbox refuses `openpty`.

use std::sync::mpsc::Receiver;

use super::*;
use crate::{Event, ProcessSpawner, Spawner};

const WAIT: Duration = Duration::from_secs(10);

fn spawn_sh(script: &str, size: TermSize) -> (Box<dyn Instance>, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let launch = Launch {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        dir: std::env::temp_dir(),
        env: vec![("FX_PTY_TEST".into(), "yes".into())],
        pty: Some(size),
    };
    let instance = ProcessSpawner
        .spawn(launch, Events::channel("t1", tx))
        .unwrap();
    (instance, rx)
}

fn input(text: &str) -> String {
    json!({"type":"input","data":STANDARD.encode(text)}).to_string()
}

/// the terminal's output, decoded and joined, until `wanted` shows in it
fn until(rx: &Receiver<Event>, wanted: &str) -> String {
    let mut seen = Vec::new();
    loop {
        let text = String::from_utf8_lossy(&seen).into_owned();
        if text.contains(wanted) {
            return text;
        }
        match rx.recv_timeout(WAIT) {
            Ok(Event::Output(line)) => seen.extend(decode(&line)),
            Ok(other) => panic!("{other:?} before {wanted:?} in {text:?}"),
            Err(_) => panic!("no {wanted:?} in {text:?}"),
        }
    }
}

fn decode(line: &str) -> Vec<u8> {
    let value: Value = serde_json::from_str(line).unwrap();
    assert_eq!(value["type"], "output");
    STANDARD.decode(value["data"].as_str().unwrap()).unwrap()
}

/// the exit code, skipping any output left
fn exit_code(rx: &Receiver<Event>) -> Option<i32> {
    loop {
        match rx.recv_timeout(WAIT).expect("an exit") {
            Event::Output(_) => {}
            Event::Exited(code) => return code,
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn outside_a_shell_runs_on_a_terminal_of_the_size_asked_for() {
    let (_instance, rx) = spawn_sh(
        "stty size; [ -t 0 ] && echo tty; echo \"env $FX_PTY_TEST\"; exit 3",
        TermSize { rows: 12, cols: 34 },
    );
    let text = until(&rx, "env yes");
    assert!(text.contains("12 34"), "{text:?}");
    assert!(
        text.contains("tty\r\n"),
        "a terminal turns \\n into \\r\\n: {text:?}"
    );
    assert_eq!(exit_code(&rx), Some(3));
}

#[test]
fn outside_keystrokes_go_in_and_a_resize_takes() {
    let (mut instance, rx) = spawn_sh(
        "echo ready; read a; echo \"got $a\"; read b; stty size",
        TermSize { rows: 24, cols: 80 },
    );
    until(&rx, "ready");
    instance.send(input("hello\n"));
    let text = until(&rx, "got hello");
    assert!(text.contains("hello\r\n"), "the terminal echoes: {text:?}");

    instance.send(r#"{"type":"resize","rows":40,"cols":100}"#.into());
    instance.send(r#"{"type":"resize","rows":0,"cols":100}"#.into()); // ignored
    instance.send(r#"{"type":"bogus"}"#.into()); // ignored
    instance.send("not json".into()); // ignored
    instance.send(input("\n"));
    until(&rx, "40 100");
    assert_eq!(exit_code(&rx), Some(0));
}

#[test]
fn outside_bytes_that_are_not_text_pass_whole() {
    let (_instance, rx) = spawn_sh(
        "printf '\\033[1mbold\\033[0m \\377'",
        TermSize { rows: 5, cols: 20 },
    );
    let mut seen = Vec::new();
    loop {
        match rx.recv_timeout(WAIT).expect("output, then an exit") {
            Event::Output(line) => seen.extend(decode(&line)),
            Event::Exited(_) => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(seen, b"\x1b[1mbold\x1b[0m \xff");
}

#[test]
fn outside_the_pid_is_the_shells() {
    let (instance, rx) = spawn_sh("echo $$", TermSize { rows: 5, cols: 20 });
    let pid = instance.pid().unwrap();
    until(&rx, &format!("{pid}\r\n"));
}

#[test]
fn outside_a_closed_terminal_ends_its_shell() {
    let (mut instance, rx) = spawn_sh("echo up; exec sleep 30", TermSize { cols: 80, rows: 24 });
    until(&rx, "up");
    instance.close();
    let _ = exit_code(&rx);
}

#[test]
fn outside_a_killed_terminal_ends_its_shell() {
    let (mut instance, rx) = spawn_sh("echo up; exec sleep 30", TermSize { cols: 80, rows: 24 });
    until(&rx, "up");
    instance.kill();
    let _ = exit_code(&rx);
}
