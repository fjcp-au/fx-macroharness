//! `audit-nano`: the dedupe across mahas sharing a log, a crash between
//! the appends and the save, the gap, the cap, and the session's side

use super::*;
use crate::audit::nano::{self, Cap, Cursors, Origin, Refusal};

const PHONE: &str = "9f1c2a3b-4d5e-4f60-8a7b-0c1d2e3f4a5b";

fn entry(seq: u64) -> NanoEntry {
    serde_json::from_value(json!({
        "event": "prompt", "client_seq": seq,
        "client_at": format!("2026-11-24 10:00:{:02}+11:00", seq % 60),
        "nano": "c1", "answer": 1, "bytes": 12,
    }))
    .unwrap()
}

fn frame(seqs: impl IntoIterator<Item = u64>) -> Vec<NanoEntry> {
    seqs.into_iter().map(entry).collect()
}

fn phone() -> Origin {
    Origin {
        client_id: PHONE.into(),
        remote: true,
    }
}

/// the `client_seq`s of the log's `nano` entries, `dropped` as 0
fn written(dir: &Path) -> Vec<u64> {
    all_entries(dir)
        .iter()
        .filter(|e| e["kind"] == "nano")
        .map(|e| e["client_seq"].as_u64().unwrap_or(0))
        .collect()
}

fn write(log: &mut Log, seqs: impl IntoIterator<Item = u64>) -> u64 {
    log.write_nano(
        &who("maha"),
        &phone(),
        &frame(seqs),
        &mut Cap::default(),
        Instant::now(),
    )
    .unwrap()
    .0
}

#[test]
fn two_mahas_sharing_a_log_write_each_entry_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut one = Log::open(dir.path(), false).unwrap();
    let mut two = Log::open(dir.path(), false).unwrap();
    assert_eq!(write(&mut one, 1..=3), 3);
    // the same frame to the other window: nothing new, the same cursor
    assert_eq!(write(&mut two, 1..=3), 3);
    assert_eq!(write(&mut two, 1..=5), 5);
    assert_eq!(write(&mut one, 4..=6), 6);
    assert_eq!(written(dir.path()), [1, 2, 3, 4, 5, 6]);
    let saved = Cursors::read(&nano::default_file(dir.path()));
    assert_eq!(saved.clients[PHONE], 6);
    assert_eq!(saved.head, one.head_seq());
    // each entry as stored: the sender's fields added, maha's own time
    let first = &all_entries(dir.path())[0];
    assert_eq!(first["client"], "phone");
    assert_eq!(first["remote"], true);
    assert_eq!(first["client_id"], PHONE);
    assert_eq!(first["client_at"], "2026-11-24 10:00:01+11:00");
    assert_ne!(first["at"], first["client_at"]);
    assert_eq!(first["agent"], "maha");
    // never notable
    assert_eq!(one.chain().unseen, 0);
    assert!(one.chain().ok);
}

#[test]
fn a_crash_between_the_appends_and_the_save_writes_nothing_twice() {
    let dir = tempfile::tempdir().unwrap();
    let mut one = Log::open(dir.path(), false).unwrap();
    assert_eq!(write(&mut one, [1]), 1);
    // another maha appended 2 and 3, then died before saving the file
    for seq in 2..=3 {
        let mut fields = serde_json::to_value(entry(seq))
            .unwrap()
            .as_object()
            .cloned()
            .unwrap();
        fields.insert("client_id".into(), json!(PHONE));
        log::append_to(
            dir.path(),
            &Stamp::now(),
            &who("maha"),
            KIND_NANO,
            fields,
            false,
        )
        .unwrap();
    }
    assert_eq!(
        Cursors::read(&nano::default_file(dir.path())).clients[PHONE],
        1
    );
    // this maha, which has not looked since, and a new one
    assert_eq!(write(&mut one, 1..=4), 4);
    let mut fresh = Log::open(dir.path(), false).unwrap();
    assert_eq!(write(&mut fresh, 2..=5), 5);
    assert_eq!(written(dir.path()), [1, 2, 3, 4, 5]);
    // a cursor file lost whole: the log alone says where the cursor is
    fs::remove_file(nano::default_file(dir.path())).unwrap();
    let mut again = Log::open(dir.path(), false).unwrap();
    assert_eq!(write(&mut again, 1..=5), 5);
    assert_eq!(written(dir.path()), [1, 2, 3, 4, 5]);
}

#[test]
fn a_gap_is_written_as_dropped_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    assert_eq!(write(&mut log, [1]), 1);
    assert_eq!(write(&mut log, [5, 6]), 6);
    assert_eq!(written(dir.path()), [1, 0, 5, 6]);
    let dropped = &all_entries(dir.path())[1];
    assert_eq!(dropped["event"], "dropped");
    assert_eq!(dropped["count"], 3);
    assert_eq!(dropped["oldest_client_at"], entry(5).client_at);
    assert_eq!(dropped["client_id"], PHONE);
    assert_eq!(dropped["client"], "phone");
    assert!(dropped.get("client_seq").is_none());
    // a first frame that starts above 1 has a gap too
    let other = Origin {
        client_id: "00000000-0000-4000-8000-000000000002".into(),
        remote: false,
    };
    log.write_nano(
        &who("maha"),
        &other,
        &frame([3]),
        &mut Cap::default(),
        Instant::now(),
    )
    .unwrap();
    let last = all_entries(dir.path());
    assert_eq!(last[last.len() - 2]["count"], 2);
    assert_eq!(last[last.len() - 2]["remote"], false);
}

#[test]
fn a_frame_over_the_cap_writes_nothing_and_the_minute_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    let mut cap = Cap::default();
    let now = Instant::now();
    let mut send = |log: &mut Log, seqs: std::ops::RangeInclusive<u64>, at: Instant| {
        log.write_nano(&who("maha"), &phone(), &frame(seqs), &mut cap, at)
    };
    for start in (1..=300).step_by(50) {
        send(&mut log, start..=start + 49, now).unwrap();
    }
    let before = written(dir.path()).len();
    assert_eq!(before, 300);
    let (refused, _) = send(&mut log, 301..=302, now).unwrap_err();
    assert!(matches!(refused, Refusal::Capped));
    assert!(refused.detail().contains("300"));
    assert_eq!(
        written(dir.path()).len(),
        before,
        "a refused frame writes nothing"
    );
    // a resend of what is written costs nothing: answered, not refused
    assert_eq!(send(&mut log, 251..=300, now).unwrap().0, 300);
    // the next frame after the minute starts it again
    assert_eq!(
        send(&mut log, 301..=302, now + Duration::from_secs(60))
            .unwrap()
            .0,
        302
    );
    assert_eq!(written(dir.path()).len(), 302);
}

#[test]
fn a_refused_frame_still_hands_back_other_windows_entries() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    let mut cap = Cap::default();
    let now = Instant::now();
    for start in (1..=300).step_by(50) {
        log.write_nano(
            &who("maha"),
            &phone(),
            &frame(start..=start + 49),
            &mut cap,
            now,
        )
        .unwrap();
    }
    // another window appends; then a frame over the cap reads it, refused
    let fields = json!({"script": "x"}).as_object().cloned().unwrap();
    log::append_to(
        dir.path(),
        &Stamp::now(),
        &who("other"),
        "script-run",
        fields,
        false,
    )
    .unwrap();
    let (refused, fresh) = log
        .write_nano(&who("maha"), &phone(), &frame([301]), &mut cap, now)
        .unwrap_err();
    assert!(matches!(refused, Refusal::Capped));
    assert_eq!(fresh.len(), 1, "the other window's entry, to be told");
    assert_eq!(fresh[0]["kind"], "script-run");
}

#[test]
fn two_mahas_sending_overlapping_frames_at_once_write_each_entry_once() {
    let dir = tempfile::tempdir().unwrap();
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let path = dir.path().to_path_buf();
            std::thread::spawn(move || {
                let mut log = Log::open(&path, false).unwrap();
                for end in 1..=40u64 {
                    write(&mut log, end.saturating_sub(4).max(1)..=end);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(written(dir.path()), (1..=40).collect::<Vec<_>>());
}

#[test]
fn a_frame_resent_twice_and_an_empty_one_answer_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    for _ in 0..3 {
        assert_eq!(write(&mut log, 1..=2), 2);
    }
    assert_eq!(write(&mut log, []), 2);
    assert_eq!(written(dir.path()), [1, 2]);
    assert_eq!(log.nano_seqs()[PHONE], 2);
}

#[test]
fn a_start_may_name_a_client_id_and_nothing_else() {
    assert_eq!(
        check(".", &json!({"client_id": PHONE})).unwrap().as_deref(),
        Some(PHONE)
    );
    assert_eq!(check(".", &json!({})).unwrap(), None);
    assert!(check(".", &json!({"client_id": "phone-1"}))
        .unwrap_err()
        .contains("not a UUID"));
}

#[test]
fn an_audit_nano_that_reaches_the_runtime_is_refused_by_its_kind() {
    let mut rt = runtime();
    let up = json!({"type": "audit-nano", "client_id": PHONE, "entries": []});
    assert_eq!(
        rt.input(4, &up).unwrap().deliveries[0].payload["kind"],
        "nano"
    );
    let bad = json!({"type": "audit-nano", "entries": 3});
    assert_eq!(
        rt.input(4, &bad).unwrap().deliveries[0].payload["kind"],
        "nano"
    );
}

#[test]
fn the_keeper_writes_a_frame_and_answers_its_sender_with_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = AuditLog::start(dir.path().to_path_buf(), false, who("maha"));
    verified(&keeper);
    let (tx, rx) = mpsc::channel();
    let mut session = AuditSession::start(&keeper, Events::channel("s1", tx));
    let mut rt = AuditRuntime::new(keeper.clone());
    // an attach without a client_id: no nano_seq
    let plain = rt.attached(2).to_watcher.remove(0);
    assert!(plain["chain"].get("nano_seq").is_none());
    keeper.name_client(3, Some(PHONE.into()));
    let named = rt.attached(3).to_watcher.remove(0);
    assert_eq!(named["chain"]["nano_seq"], 0);
    keeper.nano(3, phone(), frame(1..=2));
    let answer = loop {
        let line = next_line(&rx);
        if line["type"] == ANSWER {
            break line;
        }
    };
    assert_eq!(answer["client"], 3);
    assert_eq!(answer["frame"]["type"], "audit-nano");
    assert_eq!(answer["frame"]["chain"]["nano_seq"], 2);
    assert!(keeper.flush(Duration::from_secs(5)));
    assert_eq!(keeper.nano_seq(3), Some(2));
    assert_eq!(keeper.nano_seq(2), None);
    // to the sender alone, through the runtime
    let out = rt.output(answer);
    assert_eq!(out.deliveries[0].to, Route::Only(3));
    // a detach forgets the name
    rt.detached(3);
    assert_eq!(keeper.nano_seq(3), None);
    session.close();
}
