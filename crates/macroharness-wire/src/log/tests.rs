use super::*;

/// the old harness.log, under the state directory
const HARNESS: &str = "macroharness/harness.log";

/// `text` written to `relative` under `state`, its folder made
fn old_file(state: &Path, relative: &str, text: &str) -> PathBuf {
    let path = state.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn an_old_line_names_its_file_by_its_time_and_offset() {
    let named = |line: &str| stamped_name(line);
    let line = "2026-11-27T12:00:00.000+11:00 pid 42 fx-macroharness: can't wake x";
    assert_eq!(named(line).as_deref(), Some("2026-11-27-120000+1100.log"));
    let spaced = "2026-12-04 07:05:09.123-03:30 pid 1 x";
    assert_eq!(named(spaced).as_deref(), Some("2026-12-04-070509-0330.log"));
    let whole = named("2026-11-27T12:00:00+08:00");
    assert_eq!(whole.as_deref(), Some("2026-11-27-120000+0800.log"), "no millis");
    let month = "2026-13-01T00:00:00.000+11:00 x";
    for bad in ["", "pid 42 x", month, "2026-11-27T12:00:00.000Z x"] {
        assert_eq!(named(bad), None, "{bad:?}");
    }
}

#[test]
fn the_old_logs_move_in_once_named_by_their_first_lines() {
    let state = tempfile::tempdir().unwrap();
    let newer = "2026-12-04T09:00:00.000+08:00 pid 1 newer\n";
    let current = old_file(state.path(), HARNESS, newer);
    let older = "2026-12-01T08:00:00.000+08:00 pid 1 older\nmore\n";
    let aside = old_file(state.path(), &format!("{HARNESS}.1"), older);
    let logs = state.path().join("logs/fx-macroharness");
    let moved = move_old(state.path(), &logs);
    let older = logs.join("2026-12-01-080000+0800.log");
    let newer = logs.join("2026-12-04-090000+0800.log");
    assert_eq!(moved, vec![older.clone(), newer.clone()], "the older first");
    assert!(std::fs::read_to_string(&older).unwrap().ends_with("more\n"));
    assert!(std::fs::read_to_string(&newer).unwrap().contains("newer"));
    assert!(!current.exists() && !aside.exists(), "gone from the old place");
    assert!(move_old(state.path(), &logs).is_empty(), "once");
}

#[test]
fn the_catch_up_trace_and_the_sweeps_record_move_in_too() {
    let state = tempfile::tempdir().unwrap();
    let line = "2026-12-03T10:00:00.000+08:00 pid 7 agent replay asked\n";
    let trace = old_file(state.path(), "macroharness/catch-up.log", line);
    let record = "tmp sweep started 2026-12-03T11:00:00+08:00, mode dry-run\n";
    let swept = old_file(state.path(), "macroharness-tmp-sweep.log", record);
    let logs = state.path().join("logs");
    let moved = move_old(state.path(), &logs);
    assert_eq!(moved.len(), 2, "{moved:?}");
    assert_eq!(moved[0], logs.join("2026-12-03-100000+0800.log"), "by its first line");
    let name = moved[1].file_name().unwrap().to_str().unwrap().to_owned();
    assert!(parse_file_name(&name).is_some(), "by its last write: {name}");
    assert_eq!(std::fs::read_to_string(&moved[1]).unwrap(), record);
    assert!(!trace.exists() && !swept.exists(), "gone from the old place");
}

#[test]
fn an_old_log_with_no_time_is_named_by_its_last_write_and_a_taken_name_kept_back() {
    let state = tempfile::tempdir().unwrap();
    old_file(state.path(), HARNESS, "no time here\n");
    let logs = state.path().join("logs");
    let moved = move_old(state.path(), &logs);
    assert_eq!(moved.len(), 1, "{moved:?}");
    let name = moved[0].file_name().unwrap().to_str().unwrap().to_owned();
    assert!(parse_file_name(&name).is_some(), "{name}");

    // the same name taken: the file stays where it was, and nothing is lost
    let ours = "2026-12-04T09:00:00.000+08:00 pid 1 ours\n";
    let path = old_file(state.path(), HARNESS, ours);
    let taken = logs.join("2026-12-04-090000+0800.log");
    std::fs::write(&taken, "theirs\n").unwrap();
    assert!(move_old(state.path(), &logs).is_empty());
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "theirs\n");
    assert!(path.exists());
}

#[test]
fn a_move_cut_off_after_its_link_is_finished_at_the_next_start() {
    let state = tempfile::tempdir().unwrap();
    let ours = "2026-12-04T09:00:00.000+08:00 pid 1 ours\n";
    let path = old_file(state.path(), HARNESS, ours);
    let logs = state.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    // linked in, then the harness died before the old name went
    let target = logs.join("2026-12-04-090000+0800.log");
    std::fs::hard_link(&path, &target).unwrap();
    assert_eq!(move_old(state.path(), &logs), vec![target.clone()]);
    assert!(!path.exists(), "the old name gone");
    assert!(std::fs::read_to_string(&target).unwrap().contains("ours"));
}
