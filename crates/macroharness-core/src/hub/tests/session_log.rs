//! The info lines on clients and sessions, and a crash's error line with
//! its stderr's tail (`hub::session_log`).

use macroharness_wire::wire::EndReason;

use super::super::session_log::{
    connected_line, crash_line, ended_line, reason_name, started_line, Tails, TAIL_LINES,
    TAIL_LINE_CAP,
};

#[test]
fn a_client_says_how_it_connected() {
    assert_eq!(connected_line(3, false, true), "client 3 connected on stdio");
    assert_eq!(connected_line(4, false, false), "client 4 connected from this Mac");
    assert_eq!(connected_line(5, true, false), "client 5 connected from another machine");
}

#[test]
fn a_sessions_start_names_its_kind_place_and_pid() {
    assert_eq!(
        started_line("s3", "agent", "ms", Some(4242)),
        "session s3 started: agent at ms, pid 4242"
    );
    assert_eq!(started_line("s4", "mover", ".", None), "session s4 started: mover at .");
}

#[test]
fn an_end_says_why_and_how_it_exited() {
    let why = reason_name(EndReason::LastWatcherLeft);
    assert_eq!(why, "last-watcher-left");
    assert_eq!(
        ended_line("s3", &why, Some(0)),
        "session s3 ended (last-watcher-left), exit 0"
    );
    assert_eq!(
        ended_line("s3+1", "shutdown", None),
        "session s3+1 ended (shutdown), killed by a signal"
    );
}

#[test]
fn a_crash_is_an_exit_other_than_0_with_the_last_of_its_stderr() {
    let tail = vec!["first".to_owned(), "panicked at x".to_owned()];
    assert_eq!(
        crash_line("s3", "agent", "ms", Some(101), &tail).unwrap(),
        "session s3 (agent at ms) exited unexpectedly, exit 101; \
         the last of its stderr:\nfirst\npanicked at x"
    );
    assert_eq!(
        crash_line("s5", "mover", ".", None, &[]).unwrap(),
        "session s5 (mover at .) exited unexpectedly, killed by a signal; its stderr was empty"
    );
}

#[test]
fn an_exit_0_or_a_terminals_exit_is_no_crash() {
    assert_eq!(crash_line("s3", "agent", "ms", Some(0), &[]), None);
    assert_eq!(crash_line("s6", "terminal", "ms", Some(1), &[]), None);
    assert_eq!(crash_line("s6", "terminal", "ms", None, &[]), None);
}

#[test]
fn the_tail_keeps_the_last_lines_each_cut_short_and_is_forgotten_once_taken() {
    let mut tails = Tails::default();
    for n in 0..TAIL_LINES + 3 {
        tails.push("s3", &format!("line {n}\n"));
    }
    tails.push("s4", &"é".repeat(TAIL_LINE_CAP + 5));
    let tail = tails.take("s3");
    assert_eq!(tail.len(), TAIL_LINES);
    assert_eq!(tail[0], "line 3");
    assert_eq!(tail[TAIL_LINES - 1], format!("line {}", TAIL_LINES + 2));
    assert!(tails.take("s3").is_empty());
    let long = tails.take("s4");
    assert_eq!(long[0], format!("{}…", "é".repeat(TAIL_LINE_CAP)));
}
