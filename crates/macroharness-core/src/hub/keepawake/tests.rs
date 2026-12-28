//! Keep-awake's pure parts: what holds, the idle wait, the battery's
//! hysteresis, the wake gap and the battery text.

use super::*;

fn working() -> Load {
    Load { working: 1, ..Load::default() }
}

fn battery(percent: u8, on_ac: bool) -> Option<Battery> {
    Some(Battery { percent, on_ac })
}

#[test]
fn only_working_waiting_and_approval_states_hold() {
    assert_eq!(state_load(Some("working")), (1, 0));
    assert_eq!(state_load(Some("waiting")), (0, 1));
    assert_eq!(state_load(Some("approval")), (0, 1));
    for state in ["idle", "limited", "paused", "starting", "other"] {
        assert_eq!(state_load(Some(state)), (0, 0), "{state}");
    }
    assert_eq!(state_load(None), (0, 0));
}

#[test]
fn each_kind_of_load_holds_and_nothing_does_not() {
    assert!(!Load::default().any());
    for load in [
        Load { working: 1, ..Load::default() },
        Load { waiting: 1, ..Load::default() },
        Load { queued: 1, ..Load::default() },
        Load { stay: 1, ..Load::default() },
        Load { reminders: 1, ..Load::default() },
    ] {
        assert!(load.any(), "{load:?}");
    }
}

#[test]
fn load_takes_the_assertion_once_and_a_quiet_spell_lets_it_go_after_the_wait() {
    let start = Instant::now();
    let mut keep = KeepAwake::default();
    let Some(Change::Hold(said)) = keep.step(true, working(), battery(80, false), start) else {
        panic!("not held");
    };
    assert_eq!(
        said,
        "working 1, waiting 0, queued 0, stay awake 0, reminders due 0, battery 80%"
    );
    assert!(keep.held());
    // still loaded: nothing to do
    assert_eq!(keep.step(true, working(), None, start + EVERY), None);
    // idle: the wait starts, and holds until it is out
    let idle = start + 2 * EVERY;
    assert_eq!(keep.step(true, Load::default(), None, idle), None);
    assert_eq!(keep.deadline(true), Some(idle + IDLE_RELEASE));
    assert_eq!(keep.step(true, Load::default(), None, idle + IDLE_RELEASE / 2), None);
    assert!(keep.held());
    assert_eq!(
        keep.step(true, Load::default(), None, idle + IDLE_RELEASE),
        Some(Change::Release("idle 5 min".into()))
    );
    assert!(!keep.held());
    // nothing more to say
    assert_eq!(keep.step(true, Load::default(), None, idle + 2 * IDLE_RELEASE), None);
}

#[test]
fn work_that_comes_back_in_the_wait_starts_the_wait_again() {
    let start = Instant::now();
    let mut keep = KeepAwake::default();
    keep.step(true, working(), None, start);
    keep.step(true, Load::default(), None, start + IDLE_RELEASE / 2);
    keep.step(true, working(), None, start + IDLE_RELEASE);
    // idle again from here: the first spell doesn't count
    let again = start + IDLE_RELEASE + IDLE_RELEASE / 2;
    assert_eq!(keep.step(true, Load::default(), None, again), None);
    assert_eq!(keep.step(true, Load::default(), None, again + IDLE_RELEASE / 2), None);
    assert!(keep.held());
}

#[test]
fn the_key_off_lets_go_at_once_and_holds_nothing() {
    let start = Instant::now();
    let mut keep = KeepAwake::default();
    assert_eq!(keep.step(false, working(), None, start), None);
    keep.step(true, working(), None, start);
    assert_eq!(
        keep.step(false, working(), None, start + EVERY),
        Some(Change::Release("key off".into()))
    );
    assert_eq!(keep.deadline(false), None);
}

#[test]
fn a_battery_below_20_off_charge_lets_go_and_holds_again_above_25_or_on_charge() {
    let start = Instant::now();
    let mut keep = KeepAwake::default();
    keep.step(true, working(), battery(50, false), start);
    assert_eq!(
        keep.step(true, working(), battery(19, false), start + EVERY),
        Some(Change::Release("battery 19% below 20".into()))
    );
    // between 20 and 25, off charge: still let go
    assert_eq!(keep.step(true, working(), battery(24, false), start + 2 * EVERY), None);
    assert!(!keep.held());
    // above 25: held again
    assert!(matches!(
        keep.step(true, working(), battery(26, false), start + 3 * EVERY),
        Some(Change::Hold(_))
    ));
    keep.step(true, working(), battery(10, false), start + 4 * EVERY);
    assert!(!keep.held());
    // on charge, whatever the percent
    assert!(matches!(
        keep.step(true, working(), battery(10, true), start + 5 * EVERY),
        Some(Change::Hold(_))
    ));
    // a Mac with no battery is never low
    keep.step(true, Load::default(), None, start + 6 * EVERY);
    assert!(keep.held());
}

#[test]
fn a_refused_assertion_is_not_held_and_is_warned_of_once() {
    let start = Instant::now();
    let mut keep = KeepAwake::default();
    assert!(matches!(keep.step(true, working(), None, start), Some(Change::Hold(_))));
    assert!(keep.refuse(), "the first refusal is warned of");
    assert!(!keep.held());
    assert!(matches!(keep.step(true, working(), None, start + EVERY), Some(Change::Hold(_))));
    assert!(!keep.refuse(), "not again");
    keep.taken();
    assert!(matches!(keep.step(true, working(), None, start + 2 * EVERY), Some(Change::Hold(_))));
    keep.refuse();
    // taken once, a new refusal is warned of again
    keep.taken();
    assert!(keep.refuse());
}

#[test]
fn a_sleep_is_the_wall_clock_running_on_past_the_awake_clock() {
    let s = Duration::from_secs;
    // a normal minute
    assert_eq!(suspended(60, s(60)), None);
    // 15 minutes of wall clock, 1 second awake
    assert_eq!(suspended(900, s(1)), Some(899));
    // a clock set back
    assert_eq!(suspended(-300, s(1)), None);
    // under the gap: 29 s, and exactly 30 s
    assert_eq!(suspended(30, s(1)), None);
    assert_eq!(suspended(30, s(0)), None);
    assert_eq!(suspended(29, s(0)), None);
    assert_eq!(suspended(31, s(0)), Some(31));
    assert_eq!(suspended(32, s(1)), Some(31));
}

#[test]
fn the_wake_line_names_the_gap_and_the_reminders_due() {
    assert_eq!(
        wake_line(899, 900, 1, &[]),
        "host was suspended for about 899 s (wall clock moved 900 s, awake 1 s); no reminders due"
    );
    assert_eq!(
        wake_line(899, 900, 1, &["ms/2026-12-15-100000+0800 r1".into()]),
        "host was suspended for about 899 s (wall clock moved 900 s, awake 1 s); \
         1 reminder due: ms/2026-12-15-100000+0800 r1; it fires once now"
    );
    assert!(wake_line(5, 40, 35, &["a b".into(), "c d".into()])
        .ends_with("2 reminders due: a b, c d; each fires once now"));
}

#[test]
fn the_battery_comes_from_pmset() {
    let on_battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t87%; discharging; 3:20 remaining present: true\n";
    assert_eq!(battery_from(on_battery), battery(87, false));
    let charging = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t18%; charging; 1:02 remaining present: true\n";
    assert_eq!(battery_from(charging), battery(18, true));
    let full = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n";
    assert_eq!(battery_from(full), battery(100, true));
    // a Mac with no battery
    assert_eq!(battery_from("Now drawing from 'AC Power'\n"), None);
    assert_eq!(battery_from(""), None);
}
