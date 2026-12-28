use serde_json::json;

use super::*;

#[test]
fn entries_go_oldest_first_one_at_a_time() {
    let mut queue = Queue::default();
    assert!(queue.is_empty() && queue.pop().is_none());
    assert_eq!(queue.push(Source::Mail, None, "first"), "q1");
    assert_eq!(queue.push(Source::Mail, None, "second"), "q2");
    assert_eq!(
        queue.to_json(),
        json!([
            {"id": "q1", "source": "mail", "text": "first"},
            {"id": "q2", "source": "mail", "text": "second"},
        ])
    );
    assert_eq!(queue.pop().map(|entry| entry.text), Some("first".into()));
    assert_eq!(queue.pop().map(|entry| entry.text), Some("second".into()));
    assert!(queue.is_empty());
    // ids are never reused
    assert_eq!(queue.push(Source::Mail, None, "third"), "q3");
}

#[test]
fn a_watchers_lines_go_before_mail_each_oldest_first() {
    let mut queue = Queue::default();
    queue.push(Source::Mail, None, "check your macromail");
    queue.push(Source::Watcher, Some(1), "and tabs");
    queue.push(Source::Watcher, Some(2), "/switch-convo x");
    assert_eq!(
        queue.to_json(),
        json!([
            {"id": "q2", "source": "watcher", "client": 1, "text": "and tabs"},
            {"id": "q3", "source": "watcher", "client": 2, "text": "/switch-convo x"},
            {"id": "q1", "source": "mail", "text": "check your macromail"},
        ])
    );
    let order: Vec<String> = std::iter::from_fn(|| queue.pop().map(|entry| entry.id)).collect();
    assert_eq!(order, ["q2", "q3", "q1"]);
}

#[test]
fn a_source_withdraws_its_own_entries() {
    let mut queue = Queue::default();
    assert!(!queue.has(Source::Mail) && !queue.withdraw(Source::Mail));
    queue.push(Source::Mail, None, "check");
    queue.push(Source::Watcher, Some(1), "mine");
    assert!(queue.has(Source::Mail));
    assert!(queue.withdraw(Source::Mail));
    assert!(!queue.has(Source::Mail) && queue.has(Source::Watcher));
}

#[test]
fn take_and_texts_see_one_source_in_order() {
    let mut queue = Queue::default();
    queue.push(Source::Mail, None, "check");
    queue.push(Source::Watcher, Some(1), "one");
    queue.push(Source::Watcher, Some(2), "two");
    assert_eq!(queue.texts(Source::Watcher), ["one", "two"]);
    let taken = queue.take(Source::Watcher);
    let texts: Vec<&str> = taken.iter().map(|entry| entry.text.as_str()).collect();
    assert_eq!(texts, ["one", "two"]);
    assert_eq!(taken[1].client, Some(2));
    assert!(queue.texts(Source::Watcher).is_empty() && queue.has(Source::Mail));
}

#[test]
fn unqueue_takes_back_a_watchers_entry_only() {
    let mut queue = Queue::default();
    let mail = queue.push(Source::Mail, None, "check");
    let mine = queue.push(Source::Watcher, Some(1), "mine");
    assert!(queue.unqueue(&mail).unwrap_err().contains("mail's"));
    assert!(queue.unqueue("q9").unwrap_err().contains("no queued entry"));
    assert_eq!(queue.unqueue(&mine), Ok(()));
    assert!(queue.unqueue(&mine).is_err());
    assert!(queue.has(Source::Mail) && !queue.has(Source::Watcher));
}

/// a line's other fields, from JSON
fn fields(value: serde_json::Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

#[test]
fn a_watchers_plain_lines_go_together_and_a_shell_line_or_mail_alone() {
    let mut queue = Queue::default();
    queue.push(Source::Mail, None, "check your macromail");
    queue.push_line(
        Source::Watcher,
        Some(1),
        "one",
        fields(json!({"editor_context": 1})),
    );
    queue.push_line(
        Source::Watcher,
        Some(2),
        "two",
        fields(json!({"shell": null, "editor_context": 2})),
    );
    queue.push_line(
        Source::Watcher,
        Some(1),
        "ls",
        fields(json!({"shell": "1"})),
    );
    queue.push_line(
        Source::Watcher,
        Some(1),
        "pwd",
        fields(json!({"shell": "2"})),
    );
    queue.push(Source::Watcher, Some(1), "three");
    let texts = |batch: Vec<Entry>| {
        batch
            .into_iter()
            .map(|entry| entry.text)
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(queue.pop_batch()), ["one", "two"]);
    assert_eq!(texts(queue.pop_batch()), ["ls"]);
    assert_eq!(texts(queue.pop_batch()), ["pwd"]);
    assert_eq!(texts(queue.pop_batch()), ["three"]);
    assert_eq!(texts(queue.pop_batch()), ["check your macromail"]);
    assert!(queue.pop_batch().is_empty() && queue.is_empty());
}

#[test]
fn a_batch_goes_as_one_entry_joined_with_a_blank_line() {
    let mut queue = Queue::default();
    assert!(queue.pop_joined().is_none());
    queue.push_line(
        Source::Watcher,
        Some(1),
        "one",
        fields(json!({"editor_context": 1})),
    );
    queue.push_line(
        Source::Watcher,
        Some(2),
        "two",
        fields(json!({"editor_context": 2})),
    );
    queue.push(Source::Mail, None, "check");
    queue.push(Source::Mail, None, "check again");
    let joined = queue.pop_joined().expect("an entry");
    assert_eq!((joined.id.as_str(), joined.client), ("q1", Some(1)));
    assert_eq!(joined.text, "one\n\ntwo");
    assert_eq!(joined.rest, fields(json!({"editor_context": 2})));
    // mail never joins, even mail
    assert_eq!(
        queue.pop_joined().map(|entry| entry.text),
        Some("check".into())
    );
    assert_eq!(
        queue.pop_joined().map(|entry| entry.text),
        Some("check again".into())
    );
}

#[test]
fn append_adds_to_the_last_plain_watcher_entry_else_makes_one() {
    let mut queue = Queue::default();
    queue.push(Source::Mail, None, "check");
    // none yet: a new entry, ahead of mail
    assert_eq!(queue.append(Some(1), "one", Map::new()), "q2");
    assert_eq!(
        queue.append(Some(2), "two", fields(json!({"editor_context": 2}))),
        "q2"
    );
    assert_eq!(
        queue.to_json(),
        json!([
            {"id": "q2", "source": "watcher", "client": 1, "text": "one\n\ntwo"},
            {"id": "q1", "source": "mail", "text": "check"},
        ])
    );
    // a `$` line is never appended to, nor appended
    assert_eq!(
        queue.append(Some(1), "ls", fields(json!({"shell": "1"}))),
        "q3"
    );
    assert_eq!(queue.append(Some(1), "three", Map::new()), "q4");
    let joined = queue.pop_joined().expect("an entry");
    assert_eq!(joined.text, "one\n\ntwo");
    assert_eq!(joined.rest, fields(json!({"editor_context": 2})));
}

#[test]
fn a_schedules_run_goes_behind_a_watchers_lines_alone_and_once() {
    let mut queue = Queue::default();
    assert_eq!(queue.push_schedule("sp-1", "scheduled prompt"), "q1");
    assert_eq!(queue.push(Source::Mail, None, "mail"), "q2");
    assert_eq!(queue.push(Source::Watcher, Some(1), microprotocol::agents::STARTER_FELIX), "q3");
    assert!(queue.has_schedule("sp-1") && !queue.has_schedule("sp-2"));
    assert_eq!(
        queue.to_json(),
        json!([
            {"id": "q3", "source": "watcher", "client": 1, "text": microprotocol::agents::STARTER_FELIX},
            {"id": "q1", "source": "schedule", "text": "scheduled prompt"},
            {"id": "q2", "source": "mail", "text": "mail"},
        ])
    );
    assert!(queue.unqueue("q1").is_err(), "the harness's, not a watcher's");
    assert_eq!(queue.pop_joined().map(|entry| entry.id), Some("q3".into()));
    let run = queue.pop_joined().expect("the run");
    assert_eq!((run.source, run.schedule.as_deref()), (Source::Schedule, Some("sp-1")));
    assert_eq!(run.rest, fields(json!({"reminder": "sp-1"})), "its line names it");
    assert!(!queue.has_schedule("sp-1"));
}

#[test]
fn a_gone_schedules_runs_are_withdrawn() {
    let mut queue = Queue::default();
    queue.push_schedule("sp-1", "one");
    queue.push_schedule("sp-2", "two");
    queue.push(Source::Mail, None, "mail");
    assert!(queue.withdraw_schedules(|id| id == "sp-1"));
    assert!(!queue.withdraw_schedules(|id| id == "sp-1"));
    assert_eq!(queue.texts(Source::Schedule), ["two"]);
    assert_eq!(queue.texts(Source::Mail), ["mail"]);
}

#[test]
fn the_waiting_runs_are_named_by_their_reminders_and_taken_with_them() {
    let mut queue = Queue::default();
    queue.push_schedule("sp-1", "one");
    queue.push(Source::Mail, None, "mail");
    queue.push_schedule("sp-2", "two");
    assert_eq!(queue.schedules(), ["sp-1", "sp-2"]);
    let taken = queue.take(Source::Schedule);
    let ids: Vec<_> = taken.iter().map(|entry| entry.schedule.as_deref()).collect();
    assert_eq!(ids, [Some("sp-1"), Some("sp-2")], "a restart carries them by id");
    assert!(queue.schedules().is_empty());
    assert_eq!(queue.texts(Source::Mail), ["mail"]);
}

#[test]
fn a_call_reminders_new_result_replaces_its_older_waiting_one() {
    let mut queue = Queue::default();
    queue.push(Source::Mail, None, "mail");
    let (_, replaced) = queue.replace_call_result("r1", "old");
    assert_eq!(replaced, 0);
    queue.push(Source::Mail, None, "more mail");
    let (_, replaced) = queue.replace_call_result("r1", "new");
    assert_eq!(replaced, 1);
    assert_eq!(queue.texts(Source::Schedule), ["new"]);
    // its line carries no reminder id
    let taken = queue.take(Source::Schedule);
    assert_eq!(taken.len(), 1);
    assert!(taken[0].rest.get("reminder").is_none());
    assert_eq!(taken[0].call.as_deref(), Some("r1"));
}

#[test]
fn call_results_of_two_reminders_both_stay() {
    let mut queue = Queue::default();
    queue.replace_call_result("r1", "one");
    queue.replace_call_result("r2", "two");
    assert_eq!(queue.texts(Source::Schedule), ["one", "two"]);
    assert!(!queue.has_schedule("r1"));
    assert!(queue.schedules().is_empty());
}

#[test]
fn a_call_result_is_not_a_waiting_run_and_neither_replaces_the_other() {
    let mut queue = Queue::default();
    queue.push_schedule("r1", "run");
    queue.replace_call_result("r1", "result");
    assert!(queue.has_schedule("r1"));
    assert_eq!(queue.schedules(), ["r1"]);
    assert_eq!(queue.texts(Source::Schedule), ["run", "result"]);
    queue.replace_call_result("r1", "newer");
    assert_eq!(queue.texts(Source::Schedule), ["run", "newer"]);
}

#[test]
fn a_cancelled_reminders_waiting_call_result_is_withdrawn() {
    let mut queue = Queue::default();
    queue.replace_call_result("r1", "one");
    queue.replace_call_result("r2", "two");
    assert!(queue.withdraw_schedules(|id| id == "r1"));
    assert_eq!(queue.texts(Source::Schedule), ["two"]);
}
