//! A slow microspace walk and a slow hub turn, logged at their thresholds'
//! edges (`hub::slow`, 063939)

use std::time::Duration;

use std::time::Instant;

use super::super::counts::Counts;
use super::super::slow::{kind, stuck, Deadlines, Pass, PassShare, Steps, named, queue_wait_line, request_kind, turn_line, walk_line};
use super::super::{HubMsg, Settings};

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

#[test]
fn the_thresholds_are_100_ms_for_a_walk_and_500_ms_for_a_turn() {
    assert_eq!(Settings::SLOW_WALK, ms(100));
    assert_eq!(Settings::SLOW_TURN, ms(500));
}

#[test]
fn a_walk_over_100_ms_is_logged_with_its_time_and_count() {
    assert_eq!(
        walk_line(ms(101), Settings::SLOW_WALK, 7).as_deref(),
        Some("slow microspace walk: 101 ms, 7 microspaces found")
    );
}

#[test]
fn a_walk_of_100_ms_or_less_is_not_logged() {
    assert_eq!(walk_line(ms(99), Settings::SLOW_WALK, 7), None);
    assert_eq!(walk_line(ms(100), Settings::SLOW_WALK, 7), None);
}

#[test]
fn a_turn_over_500_ms_is_logged_with_its_time_and_kind() {
    assert_eq!(
        turn_line(ms(501), ms(480), Settings::SLOW_TURN, "client line (rescan)").as_deref(),
        Some("slow hub turn: 501 ms, handling client line (rescan): handle 480 ms, ticks 21 ms")
    );
}

#[test]
fn a_request_names_its_type_and_nothing_else() {
    assert_eq!(request_kind(r#"{"type":"rescan","req":"r1"}"#), "rescan");
    assert_eq!(request_kind(r#"{"req":"r1","type":"star-on"}"#), "star-on");
    // a type that is no protocol name never reaches the log
    assert_eq!(request_kind(r#"{"type":"/private/path"}"#), "unknown");
    assert_eq!(request_kind("not json, secret text"), "unknown");
}

#[test]
fn a_turn_of_500_ms_or_less_is_not_logged() {
    assert_eq!(turn_line(ms(499), ms(0), Settings::SLOW_TURN, "timer"), None);
    assert_eq!(turn_line(ms(500), ms(0), Settings::SLOW_TURN, "timer"), None);
}

#[test]
fn a_start_attach_or_queue_start_says_how_long_it_waited_in_the_queue() {
    let (warn, text) = queue_wait_line("start", Some("r1"), 7, ms(1200));
    assert!(!warn);
    assert_eq!(
        text,
        "request start (req r1, client 7) taken after 1200 ms in the queue"
    );
    let (_, text) = queue_wait_line("attach", None, 7, ms(5));
    assert_eq!(text, "request attach (req -, client 7) taken after 5 ms in the queue");
    assert!(queue_wait_line("start", None, 7, ms(10_001)).0);
    assert!(!queue_wait_line("start", None, 7, ms(10_000)).0);
}

#[test]
fn a_turn_names_its_message_or_the_timer() {
    assert_eq!(kind(None), "timer");
    let line = HubMsg::Line {
        client: 1,
        line: "secret text".into(),
        at: Instant::now(),
    };
    assert_eq!(kind(Some(&line)), "client line");
    let disk = HubMsg::Disk {
        paths: vec!["/private/path".into()],
        rescan: false,
    };
    assert_eq!(kind(Some(&disk)), "disk");
}

#[test]
fn a_client_line_names_its_request_in_the_turn_and_other_turns_do_not() {
    assert_eq!(named("client line", Some("rescan")), "client line (rescan)");
    assert_eq!(named("timer", None), "timer");
}

#[test]
fn a_request_is_counted_and_is_the_turns_kind() {
    let mut counts = Counts::new(Instant::now());
    assert_eq!(counts.turn_kind, None);
    counts.request("rescan".into());
    assert_eq!(counts.turn_kind.as_deref(), Some("rescan"));
    // the run loop takes it before the ticks, and the counts then start afresh
    assert_eq!(counts.turn_kind.take().as_deref(), Some("rescan"));
    assert_eq!(counts.top_kinds(), "rescan 1");
}

#[test]
fn a_line_that_doesnt_parse_is_counted_as_unparsed() {
    let mut counts = Counts::new(Instant::now());
    counts.request("unparsed".into());
    assert_eq!(counts.turn_kind.as_deref(), Some("unparsed"));
    assert_eq!(counts.top_kinds(), "unparsed 1");
}

#[test]
fn the_three_commonest_kinds_come_most_first_and_a_tie_by_name() {
    let mut counts = Counts::new(Instant::now());
    for (name, times) in [("input", 2), ("rescan", 5), ("ping", 2), ("list", 1), ("stop", 2)] {
        for _ in 0..times {
            counts.request(name.into());
        }
    }
    assert_eq!(counts.top_kinds(), "rescan 5, input 2, ping 2");
}

#[test]
fn a_minute_with_no_client_line_says_none() {
    assert_eq!(Counts::new(Instant::now()).top_kinds(), "none");
}

#[test]
fn a_step_over_20_ms_is_named_in_the_turn_line_and_one_under_it_is_not() {
    assert_eq!(Settings::SLOW_STEP, ms(20));
    let mut steps = Steps::default();
    steps.record("quick", ms(20), Settings::SLOW_STEP);
    assert_eq!(steps.turn_suffix(3), "");
    steps.record("book_sync", ms(21), Settings::SLOW_STEP);
    assert_eq!(
        steps.turn_suffix(3),
        ": slow steps book_sync 21 ms (3 live sessions)"
    );
}

#[test]
fn a_quick_turns_slow_step_logs_one_line_a_minute_with_its_count_and_worst() {
    let mut steps = Steps::default();
    let start = Instant::now();
    steps.record("book_sync", ms(30), Settings::SLOW_STEP);
    assert!(steps.finish(start, false, 5).is_empty());
    steps.record("book_sync", ms(90), Settings::SLOW_STEP);
    assert!(steps.finish(start + ms(30_000), false, 5).is_empty());
    steps.record("book_sync", ms(40), Settings::SLOW_STEP);
    let lines = steps.finish(start + ms(61_000), false, 5);
    assert_eq!(
        lines,
        vec!["slow hub step book_sync: 3 times in 61 s, worst 90 ms (5 live sessions)"]
    );
}

#[test]
fn a_step_the_turn_line_named_is_counted_but_not_logged_again() {
    let mut steps = Steps::default();
    let start = Instant::now();
    steps.record("book_sync", ms(30), Settings::SLOW_STEP);
    assert!(steps.finish(start + ms(61_000), true, 5).is_empty());
}

#[test]
fn the_gap_after_a_pass_is_its_time_times_the_share_up_to_the_ceiling() {
    let (share, ceiling) = (Settings::PASS_SHARE, Settings::PASS_GAP);
    assert_eq!((share, ceiling), (4, ms(250)));
    let start = Instant::now();
    let mut pass = Pass::new(start);
    let none = Deadlines::default();
    // a 1 ms pass earns 4 ms: a message at 3 ms waits, one at 4 ms runs
    assert!(pass.due(start, true, &none));
    pass.ended(start, ms(1), share, ceiling);
    assert!(!pass.due(start + ms(3), true, &none));
    assert!(pass.due(start + ms(4), true, &none));
    // a 100 ms pass earns the ceiling, not 400 ms
    pass.ended(start, ms(100), share, ceiling);
    assert!(!pass.due(start + ms(249), true, &none));
    assert!(pass.due(start + ms(250), true, &none));
}

#[test]
fn messages_within_a_gap_run_the_pass_once_and_it_runs_at_the_gaps_end() {
    let (share, ceiling) = (Settings::PASS_SHARE, Settings::PASS_GAP);
    let start = Instant::now();
    let mut pass = Pass::new(start);
    let none = Deadlines::default();
    assert!(pass.due(start, true, &none));
    pass.ended(start, ms(30), share, ceiling);
    // 100 messages in one gap: none runs the pass, one is waiting
    for at in 1..=100 {
        assert!(!pass.due(start + ms(at), true, &none));
    }
    // the loop wakes at the gap's end (120 ms), before a later deadline
    let later = Deadlines::split([start + ms(900)].into_iter(), &[]);
    assert_eq!(pass.wake(&later, ceiling), Some(start + ms(120)));
    // a deadline inside the gap wakes it sooner
    let sooner = Deadlines::split([start + ms(100)].into_iter(), &[]);
    assert_eq!(pass.wake(&sooner, ceiling), Some(start + ms(100)));
    // the wake carries no message: it runs, and then nothing waits
    assert!(pass.due(start + ms(120), false, &none));
    pass.ended(start + ms(120), ms(30), share, ceiling);
    assert_eq!(pass.wake(&none, ceiling), None);
    // a message after the gap runs it at once
    assert!(pass.due(start + ms(240), true, &none));
}

#[test]
fn a_flood_of_19_ms_passes_takes_at_most_one_in_five_of_the_thread() {
    let (share, ceiling) = (Settings::PASS_SHARE, Settings::PASS_GAP);
    let start = Instant::now();
    let mut pass = Pass::new(start);
    let none = Deadlines::default();
    let (mut clock, mut busy, mut ran) = (ms(0), ms(0), 0);
    // a message every millisecond for ten seconds; a run takes 19 ms
    while clock < ms(10_000) {
        if pass.due(start + clock, true, &none) {
            pass.ended(start + clock + ms(19), ms(19), share, ceiling);
            clock += ms(19);
            busy += ms(19);
            ran += 1;
        } else {
            clock += ms(1);
        }
    }
    assert!(ran > 0);
    assert!(busy * 5 <= clock + ms(100), "{busy:?} of {clock:?}");
}

#[test]
fn a_deadline_inside_a_flood_gets_its_pass_at_once() {
    let (share, ceiling) = (Settings::PASS_SHARE, Settings::PASS_GAP);
    let start = Instant::now();
    let mut pass = Pass::new(start);
    pass.ended(start, ms(50), share, ceiling);
    let timer = Deadlines::split([start + ms(60)].into_iter(), &[]);
    assert!(!pass.due(start + ms(59), true, &timer));
    assert!(pass.due(start + ms(60), true, &timer));
}

#[test]
fn a_stale_deadline_neither_runs_the_pass_nor_hides_a_later_one() {
    let (share, ceiling) = (Settings::PASS_SHARE, Settings::PASS_GAP);
    let start = Instant::now();
    let mut pass = Pass::new(start);
    // a 100 ms pass earns the whole 250 ms gap
    pass.ended(start, ms(100), share, ceiling);
    // one deadline at the pass's start (stale), one inside the gap (live)
    let both = Deadlines::split([start, start + ms(100)].into_iter(), &[start]);
    // the wake is the live deadline, not the stale one's retry at 250 ms
    assert_eq!(pass.wake(&both, ceiling), Some(start + ms(100)));
    // the stale deadline doesn't run the pass, and the live one does at 100
    assert!(!pass.due(start + ms(99), true, &both));
    assert!(pass.due(start + ms(100), true, &both));
    // with nothing waiting, a stale deadline's retry is at the ceiling,
    // never the earned gap
    pass.ended(start, ms(10), share, ceiling);
    let stale = Deadlines::split([start].into_iter(), &[start]);
    assert_eq!(pass.wake(&stale, ceiling), Some(start + ceiling));
}

#[test]
fn a_deadline_is_stuck_only_when_it_was_in_the_walk_and_due_and_still_there() {
    let at = Instant::now();
    let ms = Duration::from_millis;
    let left = at - ms(5);
    let made = at - ms(3);
    let later = at + ms(5);
    let seen = [left];
    assert_eq!(stuck(&[left, made, later], &seen, at), [left]);
    assert!(stuck(&[made], &seen, at).is_empty(), "made by a step");
    assert!(stuck(&[later], &[later], at).is_empty(), "not yet due");
    assert!(stuck(&[], &seen, at).is_empty(), "gone");
}

#[test]
fn a_deadline_is_stale_only_when_a_pass_left_it_and_not_when_a_message_made_it() {
    let start = Instant::now();
    let mut pass = Pass::new(start);
    assert_eq!(pass.take_ran(), None);
    // before any pass nothing is stuck: an old deadline is live, and the
    // loop wakes for it at once, not at the ceiling
    let early = Deadlines::split([start].into_iter(), &[]);
    assert_eq!(pass.wake(&early, Settings::PASS_GAP), Some(start));
    assert!(pass.due(start, true, &early));
    assert_eq!(pass.take_ran(), Some(start));
    assert_eq!(pass.take_ran(), None, "taken once");
    pass.ended(start, ms(100), Settings::PASS_SHARE, Settings::PASS_GAP);
    // the pass left it due: it is stuck, and no longer runs the pass
    let after = Deadlines::split([start].into_iter(), &[start]);
    assert!(!pass.due(start + ms(10), true, &after));
    // a deadline a message made, with a time before the pass, is a different
    // instant: live, and it runs the pass at once
    let made = start - ms(5);
    let fresh = Deadlines::split([start, made].into_iter(), &[start]);
    assert!(pass.due(start + ms(10), true, &fresh));
}

#[test]
fn the_pass_share_line_is_written_each_minute_and_is_info_over_20_percent() {
    let start = Instant::now();
    let mut share = PassShare::default();
    assert_eq!(share.add(start, ms(0)), None);
    assert_eq!(share.add(start + ms(30_000), ms(1_000)), None);
    let (info, line) = share.add(start + ms(60_000), ms(1_000)).unwrap();
    assert!(!info);
    assert_eq!(line, "hub pass: 2000 ms in 60 s, 3.3% of the thread");
    assert_eq!(share.add(start + ms(61_000), ms(30_000)), None);
    let (info, _) = share.add(start + ms(121_000), ms(0)).unwrap();
    assert!(info);
}

#[test]
fn a_client_lines_request_names_its_client() {
    use super::super::slow::with_client;
    assert_eq!(
        with_client(Some("rescan".into()), Some(4)).as_deref(),
        Some("rescan, client 4")
    );
    assert_eq!(with_client(None, Some(4)), None);
    assert_eq!(with_client(Some("start".into()), None).as_deref(), Some("start"));
    assert_eq!(
        named("client line", with_client(Some("rescan".into()), Some(4)).as_deref()),
        "client line (rescan, client 4)"
    );
}
