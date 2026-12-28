use super::*;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// a folder like the old one, its newest record at `newest`
fn folder(state: &Path, newest: SystemTime) -> PathBuf {
    let dir = dir(state);
    fs::create_dir_all(&dir).unwrap();
    let older = id_for(newest - 3 * DAY);
    let newer = id_for(newest);
    fs::write(
        runs(state),
        format!(
            "{{\"id\":\"{newer}\",\"script\":\"x\"}}\nnot json\n{{\"kind\":\"resumed\",\"id\":\"{older}\"}}\n"
        ),
    )
    .unwrap();
    fs::write(dir.join("read.json"), "{}").unwrap();
    dir
}

/// a record id for a time: its UTC stamp and four hex digits
fn id_for(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    let days = secs.div_euclid(86_400);
    // civil from days (Howard Hinnant's), for the test's own stamps
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}{m:02}{d:02}{:02}{:02}{:02}-ab12",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

#[test]
fn a_record_id_reads_as_its_utc_time() {
    let at = id_time("20261117013502-1a2b").unwrap();
    assert_eq!(
        at.duration_since(UNIX_EPOCH).unwrap().as_secs(),
        1_794_879_302
    );
    assert_eq!(id_time("19700101000000-0000"), Some(UNIX_EPOCH));
    for bad in [
        "",
        "2026111701350",
        "2026-11-17 01:35",
        "20261317013502-1a2b",
        "x0261117013502",
    ] {
        assert_eq!(id_time(bad), None, "{bad}");
    }
    let now = UNIX_EPOCH + Duration::from_secs(1_794_879_302);
    assert_eq!(id_for(now), "20261117013502-ab12");
}

#[test]
fn a_folder_whose_newest_record_is_past_14_days_is_removed() {
    let state = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let dir = folder(state.path(), now - 15 * DAY);
    let outcome = age_out(&dir, now).unwrap();
    assert!(matches!(outcome, Outcome::Removed(age) if age >= 15 * DAY - Duration::from_secs(1)));
    assert!(!dir.exists());
    // the state dir itself stays
    assert!(state.path().is_dir());
    assert_eq!(age_out(&dir, now).unwrap(), Outcome::Absent);
}

#[test]
fn a_younger_folder_is_kept_whole() {
    let state = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    // its oldest record is past 14 days, its newest is not
    let dir = folder(state.path(), now - 13 * DAY);
    assert!(matches!(age_out(&dir, now).unwrap(), Outcome::Kept(_)));
    assert!(runs(state.path()).is_file());
    assert!(dir.join("read.json").is_file());
    // and goes once the newest is old enough
    assert!(matches!(
        age_out(&dir, now + 2 * DAY).unwrap(),
        Outcome::Removed(_)
    ));
    assert!(!dir.exists());
}

#[test]
fn with_no_record_the_newest_change_stands_for_it() {
    let state = tempfile::tempdir().unwrap();
    let dir = dir(state.path());
    fs::create_dir_all(&dir).unwrap();
    fs::write(runs(state.path()), "").unwrap();
    let now = SystemTime::now();
    // just written: kept
    assert!(matches!(age_out(&dir, now).unwrap(), Outcome::Kept(_)));
    // a check 15 days on finds every change older
    assert!(matches!(
        age_out(&dir, now + 15 * DAY).unwrap(),
        Outcome::Removed(_)
    ));
    assert!(!dir.exists());
}

#[test]
fn a_file_where_the_folder_was_is_left_alone() {
    let state = tempfile::tempdir().unwrap();
    let path = dir(state.path());
    fs::write(&path, "x").unwrap();
    assert!(age_out(&path, SystemTime::now() + 100 * DAY).is_err());
    assert!(path.is_file());
}
