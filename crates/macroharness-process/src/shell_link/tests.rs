use super::*;
use crate::{Event, Events, Instance, Launch, ProcessSpawner, Spawner};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

/// a shell function saying whether its descriptor `$1` is open
const IS_OPEN: &str =
    "is_open() { if (: >&$1) 2>/dev/null; then echo open; else echo closed; fi; }";

fn launch(script: &str) -> Launch {
    Launch {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        dir: std::env::temp_dir(),
        env: vec![],
        pty: None,
    }
}

/// `script` run as MICA would be, with a link
fn spawn_linked(script: &str) -> (Box<dyn Instance>, ShellLink, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let (instance, link) = ProcessSpawner
        .spawn_linked(launch(script), Events::channel("s1", tx))
        .unwrap();
    (instance, link.expect("a process spawner makes a link"), rx)
}

/// `script` run plainly, with no link
fn spawn_plain(script: &str) -> (Box<dyn Instance>, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let instance = ProcessSpawner
        .spawn(launch(script), Events::channel("s2", tx))
        .unwrap();
    (instance, rx)
}

/// its stdout lines until it exits, and its exit code
fn until_exit(rx: &mpsc::Receiver<Event>) -> (Vec<String>, Option<i32>) {
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(WAIT).expect("it should exit") {
            Event::Output(line) => out.push(line),
            Event::Stderr(_) => {}
            Event::Exited(code) => return (out, code),
        }
    }
}

fn is_cloexec(fd: RawFd) -> bool {
    // SAFETY: F_GETFD only reads the descriptor's flags
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(flags >= 0, "{fd} is open");
    flags & libc::FD_CLOEXEC != 0
}

#[test]
fn both_ends_are_close_on_exec_and_above_stdio() {
    let (ours, theirs) = ShellLink::pair().unwrap();
    for fd in [ours.stream().as_raw_fd(), theirs.as_raw_fd()] {
        assert!(fd > 2, "{fd}");
        assert!(is_cloexec(fd), "{fd} is close-on-exec");
    }
}

#[test]
fn mica_finds_its_end_in_the_variable_and_talks_both_ways() {
    let script = format!(
        "printf 'up\\n' >&${SHELLS_FD_ENV}; read line <&${SHELLS_FD_ENV}; echo \"got $line\""
    );
    let (_instance, link, rx) = spawn_linked(&script);
    let mut stream = link.into_stream();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut first = String::new();
    BufReader::new(&stream).read_line(&mut first).unwrap();
    assert_eq!(first, "up\n");
    stream.write_all(b"down\n").unwrap();
    assert_eq!(until_exit(&rx), (vec!["got down".to_owned()], Some(0)));
}

#[test]
fn the_link_reads_eof_once_mica_has_gone() {
    let (_instance, link, rx) = spawn_linked("sleep 0.2");
    let mut stream = link.into_stream();
    // while MICA is up: macOS refuses a socket option (EINVAL) once the
    // other end has closed
    stream.set_read_timeout(Some(WAIT)).unwrap();
    assert_eq!(until_exit(&rx).1, Some(0));
    // the harness kept no copy of MICA's end, or this would time out
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
}

#[test]
fn mica_inherits_its_end_alone_and_nobody_the_harness_end() {
    // MICA is told the harness end's number on its stdin
    let script = format!("{IS_OPEN}; read ours; is_open $ours; is_open ${SHELLS_FD_ENV}");
    let (mut mica, link, rx) = spawn_linked(&script);
    let ours = link.stream().as_raw_fd();
    // another child, spawned while the link is open, gets neither end
    let (_other, other_rx) = spawn_plain(&format!(
        "{IS_OPEN}; is_open {ours}; echo \"${{{SHELLS_FD_ENV}-unset}}\""
    ));
    assert_eq!(
        until_exit(&other_rx),
        (vec!["closed".to_owned(), "unset".to_owned()], Some(0))
    );
    mica.send(ours.to_string());
    assert_eq!(
        until_exit(&rx),
        (vec!["closed".to_owned(), "open".to_owned()], Some(0))
    );
}

/// a relayed link, MICA's end as a plain stream, and what the relay heard
fn relayed() -> (LinkWriter, UnixStream, mpsc::Receiver<LinkEvent>) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let (tx, rx) = mpsc::channel();
    let writer = ShellLink { stream: ours }
        .relay(move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
    theirs.set_read_timeout(Some(WAIT)).unwrap();
    (writer, theirs, rx)
}

#[test]
fn the_relay_hears_each_line_then_closed_at_eof() {
    let (_writer, mut theirs, rx) = relayed();
    theirs.write_all(b"{\"a\":1}\n\n  \n{\"b\":").unwrap();
    theirs.write_all(b"2}\r\n").unwrap();
    drop(theirs);
    let heard: Vec<LinkEvent> = (0..3).map(|_| rx.recv_timeout(WAIT).unwrap()).collect();
    assert_eq!(
        heard,
        vec![
            LinkEvent::Line(r#"{"a":1}"#.into()),
            LinkEvent::Line(r#"{"b":2}"#.into()),
            LinkEvent::Closed,
        ]
    );
}

#[test]
fn a_frame_over_the_cap_is_skipped_whole() {
    let mut bytes = Vec::new();
    bytes.extend(vec![b'x'; FRAME_MAX]);
    bytes.extend(b"\n");
    bytes.extend(vec![b'y'; FRAME_MAX + 10]);
    bytes.extend(b"\n{\"ok\":1}\n");
    bytes.extend(vec![b'z'; FRAME_MAX + 1]);
    let heard = std::sync::Mutex::new(Vec::new());
    read_lines(std::io::Cursor::new(bytes), |event| {
        heard.lock().unwrap().push(event);
    });
    let heard = heard.into_inner().unwrap();
    let shown: Vec<String> = heard
        .iter()
        .map(|event| match event {
            LinkEvent::Line(line) => format!("{}x{}", &line[..1], line.len()),
            LinkEvent::Closed => "closed".into(),
        })
        .collect();
    // the one at the cap is heard; the longer ones, and the unended one
    // at EOF, are not
    assert_eq!(
        shown,
        [format!("xx{FRAME_MAX}"), "{x8".into(), "closed".into()]
    );
}

#[test]
fn the_writer_sends_lines_down_and_dropping_it_ends_the_link() {
    let (writer, theirs, rx) = relayed();
    writer.send(r#"{"type":"shell-close","shell":"2"}"#.into());
    let mut reader = BufReader::new(&theirs);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"type\":\"shell-close\",\"shell\":\"2\"}\n");
    drop(writer);
    // MICA's end reads EOF, and the relay's reader ends
    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    assert!(rest.is_empty());
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), LinkEvent::Closed);
}

#[test]
fn a_link_is_never_made_for_a_pty() {
    let (tx, _rx) = mpsc::channel();
    let mut launch = launch("exit 0");
    launch.pty = Some(crate::TermSize { rows: 24, cols: 80 });
    let refused = ProcessSpawner
        .spawn_linked(launch, Events::channel("s1", tx))
        .err()
        .expect("refused");
    assert!(refused.contains("never on a PTY"), "{refused}");
}
