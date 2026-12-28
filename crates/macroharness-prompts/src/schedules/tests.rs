use super::*;

fn news() -> Reminder {
    Reminder {
        id: "rm-2026-12-01T220000Z".into(),
        prompt: "read the news".into(),
        label: "news".into(),
        schedule: Schedule {
            every: Some("1d".into()),
            ..Schedule::default()
        },
        created: "2026-12-02T09:00:00+11:00".into(),
        next_due: "2026-12-03T09:00:00+11:00".into(),
        last_ran: None,
        ..Reminder::default()
    }
}

#[test]
fn an_agents_reminders_are_read_from_its_package() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let package = dir.path();
    assert_eq!(read(package), (Vec::new(), None), "no file, no reminders");
    let text = r#"{"version": 1, "reminders": [{"id": "rm-2026-12-01T220000Z",
        "prompt": "read the news", "label": "news", "schedule": {"every": "1d"},
        "created": "2026-12-02T09:00:00+11:00", "next_due": "2026-12-03T09:00:00+11:00"}]}"#;
    fs::write(package.join(FILE), text).expect("written");
    assert_eq!(read(package), (vec![news()], None));
}

#[test]
fn an_unreadable_file_gives_none_and_is_left_for_the_toolbox() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let package = dir.path();
    fs::write(package.join(FILE), "{not json").expect("written");
    let (reminders, why) = read(package);
    assert!(reminders.is_empty());
    assert!(why.is_some());
    assert_eq!(fs::read_to_string(package.join(FILE)).expect("read"), "{not json");
    // a version this build doesn't know is unreadable too
    fs::write(package.join(FILE), r#"{"version": 2, "reminders": []}"#).expect("written");
    let (reminders, why) = read(package);
    assert!(reminders.is_empty());
    assert!(why.expect("a reason").contains("version 2"));
}

#[test]
fn a_file_with_no_switch_reads_as_on_and_an_off_one_as_off() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let text = r#"{"version": 1, "reminders": [
        {"id": "a", "prompt": "p", "schedule": {"every": "1d"}},
        {"id": "b", "prompt": "p", "schedule": {"every": "1d"}, "enabled": false}]}"#;
    fs::write(dir.path().join(FILE), text).expect("written");
    let (reminders, _) = read(dir.path());
    assert!(reminders[0].enabled, "{reminders:?}");
    assert!(!reminders[1].enabled, "{reminders:?}");
    assert!(Reminder::default().enabled);
}

#[test]
fn the_old_store_is_read_by_stamp() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let config = dir.path();
    assert_eq!(read_old(config), Ok(None), "no old store");
    let text = r#"{"version": 1, "prompts": [{"id": "sp-1", "stamp": "s1"},
        {"id": "sp-2", "stamp": "s2"}, {"id": "sp-3", "stamp": "s1"}]}"#;
    fs::write(config.join(OLD_FILE), text).expect("written");
    let by_stamp = read_old(config).expect("read").expect("a store");
    let ids = |stamp: &str| -> Vec<String> {
        by_stamp[stamp]
            .iter()
            .map(|entry| entry["id"].as_str().unwrap_or("").to_owned())
            .collect()
    };
    assert_eq!(ids("s1"), ["sp-1", "sp-3"]);
    assert_eq!(ids("s2"), ["sp-2"]);
    fs::write(config.join(OLD_FILE), "{not json").expect("written");
    assert!(read_old(config).is_err());
}

#[test]
fn a_listing_entry_takes_its_agents_names() {
    let entry = listing(&news(), "s1", "reader", Some("arch/reader"), (true, false));
    assert_eq!(entry.id, news().id);
    assert_eq!(entry.stamp, "s1");
    assert_eq!(entry.name, "reader");
    assert_eq!(entry.address.as_deref(), Some("arch/reader"));
    assert_eq!(entry.next_due, news().next_due);
    assert!(entry.queued);
    assert!(!entry.running);
    assert_eq!(entry.call, None, "a prompt reminder has no call");
}

#[test]
fn a_call_reminders_fields_are_read_and_listed() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let package = dir.path();
    let text = r#"{"version": 1, "reminders": [{"id": "rm-1", "label": "sweep",
        "schedule": {"every": "1m"}, "created": "2026-12-08T09:00:00+11:00",
        "next_due": "2026-12-08T09:01:00+11:00",
        "call": {"tool": "run-shell", "args": {"command": "./sweep.sh"}},
        "timeout": 30, "last_exit": 2}]}"#;
    fs::write(package.join(FILE), text).expect("written");
    let (reminders, why) = read(package);
    assert_eq!(why, None);
    let entry = listing(&reminders[0], "s1", "sweeper", None, (false, true));
    let call = entry.call.as_ref().expect("its call");
    assert_eq!(call.tool, "run-shell");
    assert_eq!(call.args["command"], "./sweep.sh");
    assert_eq!(entry.timeout, Some(30));
    assert_eq!(entry.last_exit, Some(2));
    assert!(entry.running && !entry.queued);
    assert_eq!(entry.prompt, "", "a call reminder may have no prompt");
    // its run, when a session must make the call, names the call in place of the prompt
    assert_eq!(run_text(&entry), "reminder \"sweep\" (every 1m): its call, run-shell: ./sweep.sh");
}

#[test]
fn a_run_names_its_label_and_schedule() {
    let mut news = listing(&news(), "s1", "reader", None, (false, false));
    assert_eq!(run_text(&news), "reminder \"news\" (every 1d): read the news");
    news.schedule = Schedule {
        calendar: Some("weekdays 09:00".into()),
        ..Schedule::default()
    };
    assert_eq!(run_text(&news), "reminder \"news\" (weekdays 09:00): read the news");
    news.schedule = Schedule {
        at: Some("2026-12-02T18:00:00+11:00".into()),
        ..Schedule::default()
    };
    assert_eq!(
        run_text(&news),
        "reminder \"news\" (at 2026-12-02T18:00:00+11:00): read the news"
    );
}
