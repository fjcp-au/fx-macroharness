//! Output ticks through the hub (`hub::ticks`): a client that asks with
//! `watch-output-ticks` is told, at most once an interval, which agent
//! sessions wrote a line since the last tick; history lines don't count,
//! and a client that never asked hears none.

use super::*;

const INTERVAL: Duration = Duration::from_millis(400);

fn rig() -> Rig {
    Rig::with(|settings| {
        settings.output_ticks = INTERVAL;
        settings.summary_interval = Duration::ZERO;
    })
}

impl Watcher {
    /// asks for ticks, and has the answer, past any other line
    fn ask_for_ticks(&self) {
        self.send(json!({"type":"watch-output-ticks","req":"t1"}));
        let answer = Outbound::WatchingOutputTicks {
            req: Some("t1".into()),
        };
        while self.next() != answer {}
    }

    /// the next tick, past any other line
    fn tick(&self) -> Vec<String> {
        loop {
            if let Outbound::OutputTicks { sessions, .. } = self.next() {
                return sessions;
            }
        }
    }
}

#[test]
fn hello_lists_the_feature() {
    let rig = rig();
    let client = rig.handle.connect();
    let Some(Outbound::Hello { features, .. }) = client.recv_timeout(WAIT) else {
        panic!("no hello")
    };
    assert!(features.iter().any(|f| f == "output-ticks"), "{features:?}");
}

#[test]
fn two_lines_within_the_interval_make_one_tick_for_the_client_that_asked() {
    let rig = rig();
    let (a, b) = (rig.client(), rig.client());
    let (session, fake) = rig.start(&a);
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));
    b.ask_for_ticks();

    // taken before the lines: a true lower bound on the tick's wait
    let before = Instant::now();
    fake.says(json!({"type":"title","activity":"working"}));
    fake.says(json!({"type":"title","activity":"idle"}));
    a.event();
    a.event();
    assert_eq!(
        b.next(),
        Outbound::OutputTicks {
            sessions: vec![session.clone()],
            workers: vec![],
        }
    );
    assert!(before.elapsed() >= INTERVAL);

    // one tick for both, and none while nothing writes
    thread::sleep(INTERVAL + Duration::from_millis(100));
    b.quiet();
    // a never asked
    a.quiet();

    // the next line makes the next tick
    fake.says(json!({"type":"title","activity":"working"}));
    a.event();
    assert_eq!(
        b.next(),
        Outbound::OutputTicks {
            sessions: vec![session],
            workers: vec![],
        }
    );
    a.quiet();
}

#[test]
fn no_tick_when_nothing_wrote() {
    let rig = rig();
    let a = rig.client();
    rig.start(&a);
    a.ask_for_ticks();
    thread::sleep(INTERVAL + Duration::from_millis(100));
    a.quiet();
}

#[test]
fn history_lines_do_not_tick() {
    let rig = rig();
    let (a, b) = (rig.client(), rig.client());
    let (_session, fake) = rig.start(&a);
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));
    b.ask_for_ticks();
    bracket(&fake, None, "start");
    a.settle();
    thread::sleep(INTERVAL + Duration::from_millis(100));
    b.quiet();
}

#[test]
fn a_tick_names_every_session_that_wrote() {
    let rig = rig();
    let (a, b) = (rig.client(), rig.client());
    let (one, first) = rig.start(&a);
    let (two, second) = rig.start(&a);
    b.ask_for_ticks();
    first.says(json!({"type":"title","activity":"working"}));
    second.says(json!({"type":"title","activity":"working"}));
    let mut both = vec![one, two];
    both.sort();
    assert_eq!(b.tick(), both);
}

#[test]
fn a_session_that_ended_before_the_tick_is_left_out() {
    // long enough for the stop to land first, even on a loaded machine
    let rig = Rig::with(|settings| {
        settings.output_ticks = Duration::from_secs(3);
        settings.summary_interval = Duration::ZERO;
    });
    let (a, b) = (rig.client(), rig.client());
    let (gone, first) = rig.start(&a);
    let (two, second) = rig.start(&a);
    b.ask_for_ticks();
    first.says(json!({"type":"title","activity":"working"}));
    second.says(json!({"type":"title","activity":"working"}));
    a.event();
    a.event();
    // the first ends within the interval
    a.send(json!({"type":"stop","session":gone}));
    a.until(|line| matches!(line, Outbound::Stopped { .. }));
    first.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    assert_eq!(b.tick(), [two]);
}
