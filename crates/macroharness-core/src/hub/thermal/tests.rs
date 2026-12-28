//! The heat's pure parts: the hold's changes, the minute, `ioreg`'s
//! output, the log's lines and its pruning.

use super::*;

/// a fixed local time, at +08:00
fn at(day: u32) -> LocalTime {
    LocalTime {
        year: 2026,
        month: 12,
        day,
        hour: 19,
        minute: 40,
        second: 0,
        millis: 0,
        offset: 8 * 3600,
        epoch: 0,
    }
}

#[test]
fn the_hold_changes_at_heavy_either_way() {
    let mut thermal = Thermal::default();
    assert!(!thermal.sampled(Some(0)));
    assert!(!thermal.sampled(Some(1)));
    assert_eq!(thermal.hot(), None);
    assert!(thermal.sampled(Some(HEAVY)));
    assert_eq!(thermal.hot(), Some(2));
    // still hot: no change
    assert!(!thermal.sampled(Some(4)));
    assert_eq!(thermal.hot(), Some(4));
    assert!(thermal.sampled(Some(1)));
    assert_eq!(thermal.hot(), None);
    // no reading holds nothing
    thermal.sampled(Some(3));
    assert!(thermal.sampled(None));
    assert_eq!(thermal.hot(), None);
}

#[test]
fn a_minute_gives_its_highest_level_once() {
    let start = Instant::now();
    let mut thermal = Thermal::default();
    thermal.sampled(Some(1));
    // the first look starts the minute
    assert_eq!(thermal.minute_due(start), None);
    thermal.sampled(Some(3));
    thermal.sampled(Some(0));
    assert_eq!(thermal.minute_due(start + SAMPLE_EVERY), None);
    assert_eq!(thermal.minute_due(start + LOG_EVERY), Some(Some(3)));
    // a minute with no reading
    assert_eq!(thermal.minute_due(start + 2 * LOG_EVERY), Some(None));
}

#[test]
fn the_watts_come_from_the_power_telemetry() {
    let text = r#"    "BatteryData" = {"SystemLoad"=1}
    "PowerTelemetryData" = {"AccumulatedSystemLoad"=6714642911,"SystemLoad"=18689,"SystemPowerIn"=18689}
"#;
    assert_eq!(system_load(text), Some(18.7));
    // outside the telemetry, or none
    assert_eq!(system_load(r#""BatteryData" = {"SystemLoad"=1}"#), None);
    assert_eq!(system_load(r#""PowerTelemetryData" = {"SystemPowerIn"=1}"#), None);
    assert_eq!(system_load(r#""PowerTelemetryData" = {"SystemLoad"=}"#), None);
}

#[test]
fn a_reading_no_mac_gives_is_none() {
    let load = |mw: &str| system_load(&format!(r#""PowerTelemetryData" = {{"SystemLoad"={mw}}}"#));
    for refused in ["0", "300", "549", "100050", "18446744073709530000"] {
        assert_eq!(load(refused), None, "{refused}");
    }
    assert_eq!(load("550"), Some(0.6));
    assert_eq!(load("600"), Some(0.6));
    assert_eq!(load("100000"), Some(100.0));
}

#[test]
fn a_command_that_runs_over_its_limit_is_cut_off() {
    let mut sleep = Command::new("sleep");
    sleep.arg("5");
    let started = Instant::now();
    assert_eq!(bounded_output(sleep, Duration::from_millis(200)), None);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn a_command_that_ends_in_time_gives_its_output_and_one_that_fails_none() {
    let mut printf = Command::new("printf");
    printf.arg("18689");
    assert_eq!(bounded_output(printf, Duration::from_secs(2)), Some(b"18689".to_vec()));
    assert_eq!(bounded_output(Command::new("false"), Duration::from_secs(2)), None);
    assert_eq!(bounded_output(Command::new("no-such-program-113134"), Duration::from_secs(2)), None);
}

#[test]
fn a_line_has_the_time_with_its_offset_and_the_readings() {
    let text = line(&at(6), Some(1), Some(18.7), Some(3.25));
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value,
        json!({"at": "2026-12-06 19:40:00+08:00", "level": 1, "watts": 18.7, "load": 3.25})
    );
    let none: serde_json::Value = serde_json::from_str(&line(&at(6), None, None, None)).unwrap();
    assert!(none["level"].is_null() && none["watts"].is_null(), "{none}");
}

#[test]
fn lines_go_in_the_day_file_and_old_days_are_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join(THERMAL_DIR);
    append(&logs, &at(6), "{\"a\":1}").unwrap();
    append(&logs, &at(6), "{\"a\":2}").unwrap();
    assert_eq!(
        std::fs::read_to_string(logs.join("2026-12-06.jsonl")).unwrap(),
        "{\"a\":1}\n{\"a\":2}\n"
    );
    for name in ["2026-11-22.jsonl", "2026-11-23.jsonl", "notes.txt", "2026-11-01.json"] {
        std::fs::write(logs.join(name), "").unwrap();
    }
    // 14 days before the 6th is the 22nd: it goes, the 23rd stays
    prune(&logs, days_from_civil(2026, 12, 6));
    let mut left: Vec<String> = std::fs::read_dir(&logs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["2026-11-01.json", "2026-11-23.jsonl", "2026-12-06.jsonl", "notes.txt"]);
}

#[test]
fn one_harness_at_a_time_holds_the_writers_lock() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join(THERMAL_DIR);
    let first = writer_lock(&logs).expect("the first takes it");
    assert!(writer_lock(&logs).is_none(), "a second must not");
    drop(first);
    assert!(writer_lock(&logs).is_some(), "free again once the first ends");
}

#[test]
fn the_levels_have_macos_names() {
    let names: Vec<&str> = (0..=5).map(level_name).collect();
    assert_eq!(names, ["nominal", "moderate", "heavy", "trapping", "sleeping", "unknown"]);
}
