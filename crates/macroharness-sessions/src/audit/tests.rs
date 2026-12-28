//! The audit log's keeper, its index and caps, and the session's runtime,
//! over a temp audit folder (never protected: its files must be removable).

use std::sync::mpsc::Receiver;

use macroharness_process::Event as Process;
use microprotocol::audit::{Follow, Verify};
use microprotocol_util::audit::{FirstKept, Head, KIND_NANO};
use serde_json::json;

use super::*;

const DAY: i64 = 86_400;
/// 2026-11-01 00:00:00 UTC
const NOV_1: i64 = 1_793_491_200;

fn stamp(epoch: i64) -> Stamp {
    Stamp {
        epoch,
        at: format!("{} 00:00:00+00:00", log::utc_day(epoch)),
    }
}

fn who(agent: &str) -> Who {
    Who {
        agent: Some(agent.into()),
        conversation: Some("2026-11-01-000000+1100".into()),
        microspace: "/m".into(),
        host: "mac".into(),
    }
}

fn fields(pairs: Value) -> Map<String, Value> {
    pairs.as_object().cloned().unwrap()
}

fn approval(subject: &str) -> Map<String, Value> {
    fields(json!({"subject": subject, "answer": "approved", "via": "phone"}))
}

fn seqs(entries: &[Value]) -> Vec<u64> {
    entries.iter().map(|e| e["seq"].as_u64().unwrap()).collect()
}

/// a log of `n` approvals by `a/one`, all on Nov 1
fn log_of(n: usize) -> (tempfile::TempDir, Log) {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    for i in 0..n {
        log.append(
            &stamp(NOV_1),
            &who("a/one"),
            "approval",
            approval(&format!("s{i}")),
        )
        .unwrap();
    }
    (dir, log)
}

#[test]
fn a_start_is_at_the_root_with_no_payload() {
    assert!(check(".", &Value::Null).is_ok());
    assert!(check("./", &json!({})).is_ok());
    assert!(check("sub", &Value::Null)
        .unwrap_err()
        .contains("macrospace root"));
    assert!(check(".", &json!({"x": 1}))
        .unwrap_err()
        .contains("bad audit start payload"));
}

#[test]
fn served_breaks_are_capped_failures_first_oldest_first() {
    let mut breaks: Vec<Break> = (1..=150)
        .map(|seq| Break {
            seq,
            kind: BreakKind::Torn,
        })
        .collect();
    breaks.push(Break {
        seq: 400,
        kind: BreakKind::Mismatch,
    });
    breaks.push(Break {
        seq: 300,
        kind: BreakKind::Gap,
    });
    let chain = Chain {
        ok: false,
        head: None,
        first_kept: FirstKept::default(),
        breaks,
        seen: 0,
        unseen: 0,
        nano_seq: None,
        alerts: true,
    };
    let out = served(&chain);
    assert_eq!(out.breaks.len(), BREAKS_CAP);
    assert!(!out.ok);
    let kept: Vec<u64> = out.breaks.iter().map(|b| b.seq).collect();
    assert!(kept.contains(&300) && kept.contains(&400));
    assert!(kept.windows(2).all(|w| w[0] <= w[1]), "oldest first");
    let small = Chain {
        breaks: chain.breaks[..3].to_vec(),
        ..chain.clone()
    };
    assert_eq!(served(&small), small);
}

#[test]
fn appends_are_verified_as_they_come_and_indexed() {
    let (_dir, mut log) = log_of(3);
    let chain = log.chain();
    assert!(chain.ok && chain.breaks.is_empty());
    assert_eq!(chain.head.as_ref().unwrap().seq, 3);
    let index = log.index().values().next().unwrap();
    assert_eq!(
        (index.first_seq, index.last_seq, index.entries),
        (Some(1), Some(3), 3)
    );
    assert_eq!(index.kinds["approval"], 3);
    assert_eq!(index.agents["a/one"], 3);
    // the next look sees nothing new
    assert!(log.refresh().unwrap().is_empty());
}

#[test]
fn another_writers_appends_are_seen_once_by_the_next_look() {
    let (dir, mut log) = log_of(2);
    let fields = fields(json!({"tool": "run-shell", "outcome": "ok", "category": "commit"}));
    log::append_to(
        dir.path(),
        &stamp(NOV_1),
        &who("b/two"),
        "tool-call",
        fields,
        false,
    )
    .unwrap();
    let fresh = log.refresh().unwrap();
    assert_eq!(seqs(&fresh), [3]);
    assert_eq!(fresh[0]["kind"], "tool-call");
    assert!(log.refresh().unwrap().is_empty());
    assert!(log.chain().ok);
    let index = log.index().values().next().unwrap();
    assert_eq!(index.categories["commit"], 1);
    assert_eq!(index.outcomes["ok"], 1);
}

#[test]
fn a_line_not_yet_whole_waits_for_its_newline() {
    let (dir, mut log) = log_of(1);
    let path = log::segments(dir.path()).unwrap().pop().unwrap();
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("{\"half");
    fs::write(&path, &text).unwrap();
    assert!(log.refresh().unwrap().is_empty());
    assert!(
        log.chain().breaks.is_empty(),
        "nothing torn until it is whole"
    );
}

#[test]
fn a_file_cut_short_is_verified_again_from_the_start() {
    let (dir, mut log) = log_of(3);
    let path = log::segments(dir.path()).unwrap().pop().unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let first = text.lines().next().unwrap();
    fs::write(&path, format!("{first}\n")).unwrap();
    assert!(
        log.refresh().unwrap().is_empty(),
        "a reread calls nothing new"
    );
    assert_eq!(log.chain().head.unwrap().seq, 1);
    assert_eq!(log.index().values().next().unwrap().entries, 1);
}

#[test]
fn an_edited_entry_is_a_mismatch() {
    let (dir, _log) = log_of(3);
    let path = log::segments(dir.path()).unwrap().pop().unwrap();
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("\"s1\"", "\"sX\"");
    fs::write(&path, text).unwrap();
    let log = Log::open(dir.path(), false).unwrap();
    let chain = log.chain();
    assert!(!chain.ok);
    assert_eq!(
        chain.breaks,
        [Break {
            seq: 2,
            kind: BreakKind::Mismatch
        }]
    );
}

#[test]
fn a_query_pages_newest_first_with_next() {
    let (_dir, log) = log_of(5);
    let query = Query {
        limit: Some(2),
        ..Query::default()
    };
    let page = log.query(&query).unwrap();
    assert_eq!(seqs(&page.entries), [5, 4]);
    assert_eq!(page.next, Some(4));
    let older = Query {
        before: page.next,
        limit: Some(2),
        ..Query::default()
    };
    let page = log.query(&older).unwrap();
    assert_eq!(seqs(&page.entries), [3, 2]);
    let last = Query {
        before: Some(2),
        limit: Some(2),
        ..Query::default()
    };
    let page = log.query(&last).unwrap();
    assert_eq!(seqs(&page.entries), [1]);
    assert_eq!(page.next, None, "no older entry: no next");
    assert!(page.chain.ok);
}

#[test]
fn a_limit_past_the_cap_is_clamped() {
    let (_dir, log) = log_of(3);
    let huge = Query {
        limit: Some(5000),
        ..Query::default()
    };
    assert_eq!(huge.page_size(), microprotocol::audit::MAX_LIMIT as usize);
    assert_eq!(seqs(&log.query(&huge).unwrap().entries), [3, 2, 1]);
    let zero = Query {
        limit: Some(0),
        ..Query::default()
    };
    let page = log.query(&zero).unwrap();
    assert_eq!(seqs(&page.entries), [3], "at least one");
    assert_eq!(page.next, Some(3));
}

#[test]
fn a_query_filters_and_skips_files_the_index_rules_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    log.append(&stamp(NOV_1), &who("a/one"), "approval", approval("x"))
        .unwrap();
    let mail =
        fields(json!({"from": "a", "to": "b", "id": "m.md", "subject": "hi", "urgent": false}));
    log.append(&stamp(NOV_1 + DAY), &who("a/one"), "mail", mail)
        .unwrap();
    log.append(
        &stamp(NOV_1 + DAY),
        &who("b/two"),
        "approval",
        approval("y"),
    )
    .unwrap();
    assert_eq!(log.index().len(), 2);
    let day_one = log.index().values().next().unwrap();
    let mails = Filter {
        kinds: vec!["mail".into()],
        ..Filter::default()
    };
    assert!(!day_one.may_match(&mails), "Nov 1 holds no mail");
    let query = Query {
        filter: mails,
        ..Query::default()
    };
    assert_eq!(seqs(&log.query(&query).unwrap().entries), [2]);
    let by_two = Query {
        filter: Filter {
            agents: vec!["b/two".into()],
            ..Filter::default()
        },
        ..Query::default()
    };
    assert_eq!(seqs(&log.query(&by_two).unwrap().entries), [3]);
}

#[test]
fn hashes_come_in_the_order_asked_null_for_none() {
    let (_dir, log) = log_of(3);
    let page = log.query(&Query::default()).unwrap();
    let hash_of = |seq: u64| {
        page.entries
            .iter()
            .find(|e| e["seq"] == seq)
            .map(|e| e["hash"].as_str().unwrap().to_owned())
    };
    let out = log.hashes(&[3, 99, 1]).unwrap();
    let got: Vec<(u64, Option<String>)> =
        out.hashes.iter().map(|h| (h.seq, h.hash.clone())).collect();
    assert_eq!(got, [(3, hash_of(3)), (99, None), (1, hash_of(1))]);
    assert!(out.chain.ok);
}

#[test]
fn a_trim_removes_old_files_and_the_chain_starts_at_first_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    log.append(&stamp(NOV_1), &who("a/one"), "approval", approval("old"))
        .unwrap();
    let later = NOV_1 + 100 * DAY;
    log.append(&stamp(later), &who("a/one"), "approval", approval("new"))
        .unwrap();
    let fresh = log
        .trim(&stamp(later), &who("maha"), log::KEEP_DAYS)
        .unwrap();
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0]["event"], "trimmed");
    assert_eq!(log::segments(dir.path()).unwrap().len(), 1);
    assert_eq!(log.index().len(), 1, "the index forgets the file");
    let chain = log.chain();
    assert!(chain.ok, "{chain:?}");
    assert_eq!(chain.first_kept.seq, 2);
    // a fresh verify agrees
    let again = Log::open(dir.path(), false).unwrap().chain();
    assert!(again.ok, "{again:?}");
    assert_eq!(again.first_kept, chain.first_kept);
}

#[test]
fn an_alert_appended_just_before_another_writers_trim_is_still_surfaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    let fence = || fields(json!({"event": "denied", "fence": true, "path": "/audit"}));
    log.append(&stamp(NOV_1), &who("a/one"), "sandbox", fence())
        .unwrap();
    assert_eq!(seqs(&log.take_surfaced()), [1]);
    // another writer, unseen: an alert on a later day, then a trim that
    // removes the file this log read last
    let later = NOV_1 + 100 * DAY;
    log::append_to(
        dir.path(),
        &stamp(later),
        &who("b/two"),
        "sandbox",
        fence(),
        false,
    )
    .unwrap();
    log::trim(
        dir.path(),
        &stamp(later),
        &who("maha"),
        log::KEEP_DAYS,
        false,
    )
    .unwrap();
    assert!(
        log.refresh().unwrap().is_empty(),
        "a reread calls nothing new"
    );
    let surfaced = log.take_surfaced();
    assert_eq!(seqs(&surfaced), [2], "the new alert, not the old one again");
    assert_eq!(surfaced[0]["agent"], "b/two");
    assert!(log.chain().ok);
}

#[test]
fn a_verifier_resumed_from_a_head_carries_on() {
    // the property the keeper's incremental verify rests on
    let (dir, log) = log_of(2);
    let head: Head = log.chain().head.unwrap();
    log::append_to(
        dir.path(),
        &stamp(NOV_1),
        &who("a/one"),
        "approval",
        approval("z"),
        false,
    )
    .unwrap();
    let mut verifier = Verifier::resume(&head, FirstKept::default());
    let path = log::segments(dir.path()).unwrap().pop().unwrap();
    let text = fs::read_to_string(path).unwrap();
    verifier.feed_line(text.lines().last().unwrap().as_bytes());
    assert!(verifier.chain().ok);
}

fn runtime() -> AuditRuntime {
    AuditRuntime::new(AuditLog::off())
}

#[test]
fn the_runtime_greets_with_the_chain_and_no_entries() {
    let mut rt = runtime();
    let catchup = rt.attached(1);
    assert_eq!(catchup.to_watcher.len(), 1);
    assert_eq!(catchup.to_watcher[0]["type"], "audit");
    assert!(catchup.to_watcher[0]["chain"]["ok"].as_bool().unwrap());
    assert!(catchup.to_watcher[0].get("entries").is_none());
    let started = rt.started(2);
    assert_eq!(started[0].to, Route::Only(2));
}

#[test]
fn a_query_goes_to_the_keeper_with_its_asker() {
    let mut rt = runtime();
    let query = json!({"type": "audit-query", "limit": 5});
    let forward = rt.input(7, &query).unwrap();
    let line: Value = serde_json::from_str(&forward.line.unwrap()).unwrap();
    assert_eq!(line, json!({"client": 7, "input": query}));
    assert!(rt.input(7, &json!({"type": "nonsense"})).is_err());
}

#[test]
fn a_verify_past_the_cap_is_refused() {
    let mut rt = runtime();
    let ok = serde_json::to_value(Input::Verify(Verify {
        seqs: (1..=SEQS_CAP as u64).collect(),
    }))
    .unwrap();
    assert!(rt.input(1, &ok).unwrap().line.is_some());
    let over = serde_json::to_value(Input::Verify(Verify {
        seqs: (0..=SEQS_CAP as u64).collect(),
    }))
    .unwrap();
    // refused with an audit-error, to the asker alone: the end of its wait
    let refused = rt.input(1, &over).unwrap();
    assert!(refused.line.is_none());
    assert_eq!(refused.deliveries.len(), 1);
    assert_eq!(refused.deliveries[0].to, Route::Only(1));
    let frame: Event = serde_json::from_value(refused.deliveries[0].payload.clone()).unwrap();
    let Event::Error(failure) = frame else {
        panic!("not an audit-error: {frame:?}")
    };
    assert_eq!(failure.kind, Refused::Verify);
    assert!(failure.detail.contains("at most"), "{}", failure.detail);
}

#[test]
fn a_request_that_cannot_be_read_is_refused_by_its_kind() {
    let mut rt = runtime();
    // a known kind, badly formed: an audit-error of that kind
    let bad = json!({"type": "audit-verify", "seqs": "all"});
    let refused = rt.input(2, &bad).unwrap();
    assert_eq!(refused.deliveries[0].payload["type"], "audit-error");
    assert_eq!(refused.deliveries[0].payload["kind"], "verify");
    // no kind at all: the wire's error
    assert!(rt.input(2, &json!({"type": "audit-export"})).is_err());
}

#[test]
fn appends_go_to_each_follower_whose_filter_passes_them() {
    let mut rt = runtime();
    let mails = Follow {
        filter: Filter {
            kinds: vec!["mail".into()],
            ..Filter::default()
        },
    };
    let follow = |follow: &Follow| serde_json::to_value(Input::Follow(follow.clone())).unwrap();
    assert!(rt.input(1, &follow(&mails)).unwrap().line.is_none());
    assert!(rt
        .input(2, &follow(&Follow::default()))
        .unwrap()
        .line
        .is_none());
    let chain = serde_json::to_value(empty_chain()).unwrap();
    let appended = json!({"type": APPENDED, "chain": chain, "entries": [
        {"seq": 1, "kind": "approval"}, {"seq": 2, "kind": "mail"}
    ]});
    let out = rt.output(appended.clone());
    let to: Vec<(Route, Vec<u64>)> = out
        .deliveries
        .iter()
        .map(|d| {
            assert_eq!(d.payload["type"], "audit-appended");
            (d.to.clone(), seqs(d.payload["entries"].as_array().unwrap()))
        })
        .collect();
    assert_eq!(
        to,
        [(Route::Only(1), vec![2]), (Route::Only(2), vec![1, 2])]
    );
    // a new follow replaces the old; a watcher gone follows nothing
    let approvals = Follow {
        filter: Filter {
            kinds: vec!["approval".into()],
            ..Filter::default()
        },
    };
    rt.input(1, &follow(&approvals)).unwrap();
    rt.detached(2);
    let out = rt.output(appended);
    assert_eq!(out.deliveries.len(), 1);
    assert_eq!(
        seqs(out.deliveries[0].payload["entries"].as_array().unwrap()),
        [1]
    );
}

#[test]
fn an_answer_goes_to_its_asker_alone() {
    let mut rt = runtime();
    let frame = json!({"type": "audit-page", "entries": [], "chain": empty_chain()});
    let out = rt.output(json!({"type": ANSWER, "client": 4, "frame": frame}));
    assert_eq!(out.deliveries.len(), 1);
    assert_eq!(out.deliveries[0].to, Route::Only(4));
    assert_eq!(out.deliveries[0].payload, frame);
}

fn next_line(rx: &Receiver<Process>) -> Value {
    loop {
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a line in time")
        {
            Process::Output(line) => return serde_json::from_str(&line).unwrap(),
            Process::Stderr(_) => continue,
            Process::Exited(code) => panic!("exited {code:?}"),
        }
    }
}

#[test]
fn the_keeper_ages_out_the_old_reports_beside_its_trim() {
    let state = tempfile::tempdir().unwrap();
    let old = crate::old_reports::dir(state.path());
    std::fs::create_dir_all(&old).unwrap();
    // a record long past 14 days old, at the keeper's first trim: the folder goes
    std::fs::write(
        crate::old_reports::runs(state.path()),
        "{\"id\":\"20000101000000-ab12\",\"script\":\"x\"}\n",
    )
    .unwrap();
    let dir = state.path().join("audit");
    let aging = Beside {
        old_reports: Some(old.clone()),
        ..Beside::default()
    };
    let keeper = AuditLog::start_beside(dir.clone(), false, who("maha"), aging.clone());
    assert!(keeper.flush(Duration::from_secs(5)));
    assert!(!old.exists());
    assert!(dir.is_dir());
    // a young one is kept
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(crate::old_reports::runs(state.path()), "").unwrap();
    let again = AuditLog::start_beside(dir, false, who("maha"), aging);
    assert!(again.flush(Duration::from_secs(5)));
    assert!(crate::old_reports::runs(state.path()).is_file());
}

#[test]
fn the_keepers_trim_and_age_out_each_write_a_harness_chore() {
    let state = tempfile::tempdir().unwrap();
    let old = crate::old_reports::dir(state.path());
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(crate::old_reports::runs(state.path()), "").unwrap();
    let beside = Beside {
        old_reports: Some(old),
        chores: true,
        ..Beside::default()
    };
    let dir = state.path().join("audit");
    let keeper = AuditLog::start_beside(dir.clone(), false, who("maha"), beside);
    assert!(keeper.flush(Duration::from_secs(5)));
    let chores: Vec<Value> = all_entries(&dir)
        .into_iter()
        .filter(|entry| entry["kind"] == "harness" && entry["event"] == "chore")
        .collect();
    let told: Vec<(&str, bool, &str)> = chores
        .iter()
        .map(|entry| {
            let text = |key: &str| entry[key].as_str().unwrap_or_default();
            (text("what"), entry["ok"].as_bool().unwrap(), text("detail"))
        })
        .collect();
    assert_eq!(
        told,
        [
            ("audit-trim", true, "nothing to trim"),
            ("report-age", true, "kept: its newest record is 0 days old"),
        ]
    );
    // routine, so they stay out of the default view
    assert!(chores.iter().all(microprotocol::audit::is_routine));
}

#[test]
fn a_chores_detail_is_one_line_and_capped() {
    assert_eq!(chore_detail("can't trim:\n  permission\tdenied "), "can't trim: permission denied");
    let long = "word ".repeat(100);
    assert_eq!(chore_detail(&long), log::cap_text(long.trim()));
    assert!(chore_detail(&long).chars().count() < long.chars().count());
}

#[test]
fn the_keeper_writes_no_chore_unless_asked() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = AuditLog::start(dir.path().to_path_buf(), false, who("maha"));
    assert!(keeper.flush(Duration::from_secs(5)));
    assert_eq!(keeper.chain().head, None);
}

#[test]
fn the_keeper_writes_answers_and_tells_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = AuditLog::start(dir.path().to_path_buf(), false, who("maha"));
    assert!(keeper.is_on());
    let (tx, rx) = mpsc::channel();
    let mut session = AuditSession::start(&keeper, Events::channel("s1", tx));
    keeper.append(who("a/one"), "approval", approval("brew upgrade"));
    let appended = next_line(&rx);
    assert_eq!(appended["type"], APPENDED);
    assert_eq!(appended["entries"][0]["subject"], "brew upgrade");
    assert!(keeper.flush(Duration::from_secs(5)));
    assert_eq!(keeper.chain().head.unwrap().seq, 1);
    session
        .send(json!({"client": 3, "input": {"type": "audit-verify", "seqs": [1, 2]}}).to_string());
    let answer = next_line(&rx);
    assert_eq!(answer["type"], ANSWER);
    assert_eq!(answer["client"], 3);
    assert_eq!(answer["frame"]["type"], "audit-hashes");
    assert!(answer["frame"]["hashes"][0]["hash"].is_string());
    assert!(answer["frame"]["hashes"][1]["hash"].is_null());
    session.close();
    loop {
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the end in time")
        {
            Process::Exited(code) => break assert_eq!(code, Some(0)),
            _ => continue,
        }
    }
    // the keeper outlives its session
    keeper.append(who("a/one"), "approval", approval("again"));
    assert!(keeper.flush(Duration::from_secs(5)));
    assert_eq!(keeper.chain().head.unwrap().seq, 2);
}

/// wait, up to 5 s, for the keeper's first verify
fn verified(keeper: &AuditLog) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !keeper.is_verified() {
        assert!(Instant::now() < deadline, "never verified");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(keeper.flush(Duration::from_secs(5)));
}

/// every entry in the folder, oldest first
fn all_entries(dir: &Path) -> Vec<Value> {
    log::segments(dir)
        .unwrap()
        .iter()
        .flat_map(|path| read_entries(path).unwrap())
        .collect()
}

#[test]
fn appends_wait_while_the_log_cannot_be_opened() {
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("audit");
    // a file where the folder should be: the log can't be read
    fs::write(&dir, "not a folder").unwrap();
    let keeper = AuditLog::start(dir.clone(), false, who("maha"));
    keeper.append(who("a/one"), "approval", approval("held"));
    assert!(keeper.flush(Duration::from_secs(5)));
    // no verify yet: no chain to serve, and no session starts
    assert!(!keeper.is_verified());
    fs::remove_file(&dir).unwrap();
    fs::create_dir(&dir).unwrap();
    verified(&keeper);
    let entries = all_entries(&dir);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["subject"], "held");
    assert!(keeper.chain().ok);
}

#[test]
fn a_break_found_is_written_once_harness_restarts_included() {
    let (dir, _log) = log_of(3);
    let path = log::segments(dir.path()).unwrap().pop().unwrap();
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("\"s1\"", "\"sX\"");
    fs::write(&path, text).unwrap();
    let breaks = |dir: &Path| -> Vec<Value> {
        all_entries(dir)
            .into_iter()
            .filter(|e| e["kind"] == "audit" && e["event"] == "break")
            .map(|e| e["break"].clone())
            .collect()
    };
    let keeper = AuditLog::start(dir.path().to_path_buf(), false, who("maha"));
    verified(&keeper);
    assert_eq!(breaks(dir.path()), [json!({"seq": 2, "kind": "mismatch"})]);
    assert!(!keeper.chain().ok);
    drop(keeper);
    // a new harness finds the same break, and the entry already written
    let keeper = AuditLog::start(dir.path().to_path_buf(), false, who("maha"));
    verified(&keeper);
    assert_eq!(breaks(dir.path()).len(), 1);
}

/// a `script-run` (always notable) by `a/one`
fn append_script_run(log: &mut Log) {
    log.append(
        &stamp(NOV_1),
        &who("a/one"),
        "script-run",
        fields(json!({"script": "tidy", "tier": "reported", "outcome": "ok"})),
    )
    .unwrap();
}

#[test]
fn the_seen_mark_starts_at_the_head_or_at_nothing() {
    // an empty log: the mark is 0, and written
    let dir = tempfile::tempdir().unwrap();
    let log = Log::open(dir.path(), false).unwrap();
    assert_eq!(log.chain().seen, 0);
    assert_eq!(
        fs::read_to_string(log::seen_path(dir.path())).unwrap(),
        r#"{"seen":0}"#
    );
    // a log with entries and no seen.json yet: its past counts as seen
    let (dir, log) = log_of(3);
    drop(log);
    fs::remove_file(log::seen_path(dir.path())).unwrap();
    let log = Log::open(dir.path(), false).unwrap();
    assert_eq!((log.chain().seen, log.chain().unseen), (3, 0));
    assert_eq!(log::read_seen(dir.path()), 3);
    // a seen.json there already is kept as it is
    drop(log);
    fs::write(log::seen_path(dir.path()), r#"{"seen":1}"#).unwrap();
    let log = Log::open(dir.path(), false).unwrap();
    assert_eq!(log.chain().seen, 1);
}

#[test]
fn the_seen_mark_is_never_a_segment_trimmed_or_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    log.append(&stamp(NOV_1), &who("a/one"), "approval", approval("old"))
        .unwrap();
    let later = NOV_1 + 100 * DAY;
    log.append(&stamp(later), &who("a/one"), "approval", approval("new"))
        .unwrap();
    log.mark_seen(2).unwrap();
    let seen = log::seen_path(dir.path());
    let is_seen = |path: &Path| path == seen.as_path();
    assert!(!log::segments(dir.path())
        .unwrap()
        .iter()
        .any(|p| is_seen(p)));
    assert!(log.refresh().unwrap().is_empty());
    log.trim(&stamp(later), &who("maha"), log::KEEP_DAYS)
        .unwrap();
    assert!(seen.exists(), "a trim keeps seen.json");
    assert_eq!(log::read_seen(dir.path()), 2);
    assert!(!log.index().keys().any(|p| is_seen(p)), "never indexed");
    assert!(!log::segments(dir.path())
        .unwrap()
        .iter()
        .any(|p| is_seen(p)));
    let again = Log::open(dir.path(), false).unwrap();
    assert!(!again.index().keys().any(|p| is_seen(p)));
    assert_eq!(again.chain().seen, 2);
}

#[test]
fn unseen_counts_the_notable_entries_above_a_clamped_mark() {
    let (dir, mut log) = log_of(2);
    append_script_run(&mut log); // 3, notable
    let mail = |first: bool| {
        let mut mail = fields(json!({"from": "a", "to": "b", "subject": "hi"}));
        if first {
            mail.insert("first_from_other".into(), json!(true));
        }
        mail
    };
    log.append(&stamp(NOV_1), &who("a/one"), "mail", mail(false))
        .unwrap(); // 4, not notable
    log.append(&stamp(NOV_1), &who("a/one"), "mail", mail(true))
        .unwrap(); // 5, notable
    let chain = log.chain();
    assert_eq!((chain.seen, chain.unseen), (0, 2));
    assert_eq!(log.mark_seen(3).unwrap(), 3);
    assert_eq!(log.unseen(), 1);
    // past the head: clamped to it, so a wrong seq can't pin the mark
    assert_eq!(log.mark_seen(99).unwrap(), 5);
    assert_eq!(log.unseen(), 0);
    // the maximum wins
    assert_eq!(log.mark_seen(2).unwrap(), 5);
    assert_eq!(log::read_seen(dir.path()), 5);
    // another harness raising it is seen once
    append_script_run(&mut log); // 6
    log::raise_seen(dir.path(), 6).unwrap();
    assert!(log.reread_seen());
    assert!(!log.reread_seen());
    assert_eq!((log.chain().seen, log.chain().unseen), (6, 0));
}

#[test]
fn a_query_may_ask_for_notable_entries_only() {
    let (_dir, mut log) = log_of(2);
    append_script_run(&mut log); // 3
    let query = |filter: Value| -> Vec<u64> {
        let query: Query = serde_json::from_value(json!({"filter": filter})).unwrap();
        seqs(&log.query(&query).unwrap().entries)
    };
    assert_eq!(query(json!({"notable": true})), [3]);
    assert_eq!(
        query(json!({"notable": true, "kinds": ["approval"]})),
        [] as [u64; 0]
    );
    assert_eq!(query(json!({})), [3, 2, 1]);
}

#[test]
fn a_notable_entry_a_follow_misses_still_brings_the_chain() {
    let mut rt = runtime();
    let follow = |filter: Value| json!({"type": "audit-follow", "filter": filter});
    rt.input(1, &follow(json!({"notable": true}))).unwrap();
    rt.input(2, &follow(json!({"kinds": ["approval"]})))
        .unwrap();
    rt.attached(3); // watching, following nothing
    let chain = serde_json::to_value(empty_chain()).unwrap();
    let appended = |entries: Value| json!({"type": APPENDED, "chain": chain, "entries": entries});
    let to = |out: Outcome| -> Vec<(Route, Vec<u64>)> {
        out.deliveries
            .iter()
            .map(|d| {
                assert_eq!(d.payload["type"], "audit-appended");
                assert!(d.payload["chain"].is_object());
                (d.to.clone(), seqs(d.payload["entries"].as_array().unwrap()))
            })
            .collect()
    };
    let both = json!([{"seq": 1, "kind": "approval"}, {"seq": 2, "kind": "script-run"}]);
    assert_eq!(
        to(rt.output(appended(both))),
        [
            (Route::Only(1), vec![2]),
            (Route::Only(2), vec![1]),
            (Route::Only(3), vec![]),
        ]
    );
    // nothing notable: only a follow that passes it hears of it
    let plain = json!([{"seq": 3, "kind": "approval"}]);
    assert_eq!(to(rt.output(appended(plain))), [(Route::Only(2), vec![3])]);
}

#[test]
fn an_audit_seen_goes_to_the_keeper_and_the_mark_to_every_watcher() {
    let mut rt = runtime();
    let forward = rt
        .input(4, &json!({"type": "audit-seen", "seq": 7}))
        .unwrap();
    let line: Value = serde_json::from_str(&forward.line.unwrap()).unwrap();
    assert_eq!(line["client"], 4);
    assert_eq!(line["input"]["seq"], 7);
    let chain = Chain {
        seen: 7,
        unseen: 1,
        ..empty_chain()
    };
    let out = rt.output(json!({"type": MARKED, "chain": chain}));
    assert_eq!(out.deliveries.len(), 1);
    assert_eq!(out.deliveries[0].to, Route::All);
    let frame: Event = serde_json::from_value(out.deliveries[0].payload.clone()).unwrap();
    let Event::Seen(marked) = frame else {
        panic!("not an audit-seen: {frame:?}")
    };
    assert_eq!((marked.chain.seen, marked.chain.unseen), (7, 1));
    // a seen with no seq is refused by its kind
    let refused = rt.input(4, &json!({"type": "audit-seen"})).unwrap();
    assert_eq!(refused.deliveries[0].payload["kind"], "seen");
    // an audit-notified the hub didn't take is refused here
    let notified = json!({"type": "audit-notified", "session": "s", "location": ".",
        "what": "mail", "title": "t", "body": "b"});
    let refused = rt.input(4, &notified).unwrap();
    assert_eq!(refused.deliveries[0].payload["kind"], "notified");
}

#[test]
fn the_keeper_raises_the_mark_clamped_to_its_head() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = AuditLog::start(dir.path().to_path_buf(), false, who("maha"));
    let (tx, rx) = mpsc::channel();
    let mut session = AuditSession::start(&keeper, Events::channel("s1", tx));
    keeper.append(
        who("a/one"),
        "script-run",
        fields(json!({"script": "tidy", "outcome": "ok"})),
    );
    assert!(keeper.flush(Duration::from_secs(5)));
    session.send(json!({"client": 3, "input": {"type": "audit-seen", "seq": 50}}).to_string());
    let marked = loop {
        let line = next_line(&rx);
        if line["type"] == MARKED {
            break line;
        }
    };
    assert_eq!(marked["chain"]["seen"], 1);
    assert_eq!(marked["chain"]["unseen"], 0);
    assert_eq!(log::read_seen(dir.path()), 1);
    session.close();
}

#[test]
fn an_off_log_keeps_nothing() {
    let keeper = AuditLog::off();
    assert!(!keeper.is_on());
    keeper.append(who("a/one"), "approval", approval("x"));
    assert!(keeper.flush(Duration::from_millis(10)));
    assert!(keeper.chain().head.is_none());
}

#[test]
fn the_seen_seed_of_an_empty_log_never_lands_over_another() {
    let dir = tempfile::tempdir().unwrap();
    // the first seeds 0; a second finds the file and keeps it
    assert_eq!(seed_seen(dir.path(), 0).unwrap(), 0);
    assert_eq!(log::read_seen(dir.path()), 0);
    assert_eq!(log::raise_seen(dir.path(), 5).unwrap(), 5);
    assert_eq!(seed_seen(dir.path(), 0).unwrap(), 5);
    assert_eq!(log::read_seen(dir.path()), 5);
    // many at once: every one answers the mark the file holds
    let other = tempfile::tempdir().unwrap();
    let path = other.path().to_path_buf();
    let seeds: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || seed_seen(&path, 0).unwrap())
        })
        .collect();
    for seed in seeds {
        assert_eq!(seed.join().unwrap(), 0);
    }
    assert_eq!(log::read_seen(&path), 0);
}

/// a `script-run` of `script` by `agent`, with the given extra fields
fn run_of(log: &mut Log, agent: &str, script: &str, extra: Value) {
    let mut entry = fields(json!({"script": script, "tier": "reported", "exit_code": 0}));
    entry.extend(fields(extra));
    log.append(&stamp(NOV_1), &who(agent), "script-run", entry)
        .unwrap();
}

/// the `why`s of the surfaced script runs, in order
fn whys(log: &Log) -> Vec<(String, String)> {
    log.take_surfaced()
        .iter()
        .filter(|entry| entry["kind"] == "script-run")
        .map(|entry| {
            (
                entry["script"].as_str().unwrap().to_owned(),
                entry["why"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_new_or_changed_script_run_is_surfaced_with_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Log::open(dir.path(), false).unwrap();
    let pair = |s: &str, w: &str| (s.to_owned(), w.to_owned());
    // a name never run: new; again with the same sha: nothing
    run_of(&mut log, "a/one", "x", json!({"sha": "s1"}));
    run_of(&mut log, "a/one", "x", json!({"sha": "s1"}));
    assert_eq!(whys(&log), [pair("x", "new")]);
    // a new sha: changed; back to the old one: nothing (sets, not the last)
    run_of(&mut log, "a/one", "x", json!({"sha": "s2"}));
    run_of(&mut log, "a/one", "x", json!({"sha": "s1"}));
    assert_eq!(whys(&log), [pair("x", "changed")]);
    // the first helpers_sha sets the baseline; a new one is helpers-changed
    run_of(&mut log, "a/one", "x", json!({"sha": "s1", "helpers_sha": "h1"}));
    run_of(&mut log, "a/one", "x", json!({"sha": "s1", "helpers_sha": "h2"}));
    assert_eq!(whys(&log), [pair("x", "helpers-changed")]);
    // a changed sha with changed helpers is changed (the stronger reason)
    run_of(&mut log, "a/one", "x", json!({"sha": "s3", "helpers_sha": "h3"}));
    assert_eq!(whys(&log), [pair("x", "changed")]);
    // no sha is never new; notify pushes every run; a failed run of a new
    // version still pushes
    run_of(&mut log, "a/one", "y", json!({}));
    run_of(&mut log, "a/one", "y", json!({"sha": "t1"}));
    run_of(&mut log, "a/one", "n", json!({"sha": "u1", "notify": true}));
    run_of(&mut log, "a/one", "n", json!({"sha": "u1", "notify": true}));
    run_of(&mut log, "a/one", "f", json!({"sha": "v1", "exit_code": 1}));
    assert_eq!(
        whys(&log),
        [
            pair("y", "changed"),
            pair("n", "new"),
            pair("n", "notify"),
            pair("f", "new")
        ]
    );
}

#[test]
fn the_scripts_seen_before_a_start_are_known_and_not_surfaced() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut log = Log::open(dir.path(), false).unwrap();
        run_of(&mut log, "a/one", "x", json!({"sha": "s1"}));
    }
    let mut log = Log::open(dir.path(), false).unwrap();
    assert!(log.take_surfaced().is_empty(), "nothing old again");
    run_of(&mut log, "a/one", "x", json!({"sha": "s1"}));
    assert!(whys(&log).is_empty(), "known from the chain");
    run_of(&mut log, "a/one", "x", json!({"sha": "s2"}));
    assert_eq!(whys(&log), [("x".to_owned(), "changed".to_owned())]);
}

mod nano;

#[test]
fn a_request_is_named_by_its_type_whether_or_not_it_parses() {
    for (kind, refused) in [
        ("audit-query", Refused::Query),
        ("audit-follow", Refused::Follow),
        ("audit-verify", Refused::Verify),
        ("audit-notified", Refused::Notified),
        ("audit-seen", Refused::Seen),
        ("audit-nano", Refused::Nano),
    ] {
        assert_eq!(refused_kind(&json!({"type": kind, "junk": 1})), Some(refused));
    }
    assert_eq!(refused_kind(&json!({"type": "ping"})), None);
    assert_eq!(refused_kind(&json!({"no": "type"})), None);
}

#[test]
fn a_refusal_is_an_audit_error_frame_naming_the_request() {
    let frame = refusal(Refused::Verify, "no way".into());
    assert_eq!(frame["type"], "audit-error", "{frame}");
    assert_eq!(frame["kind"], "verify", "{frame}");
    assert_eq!(frame["detail"], "no way", "{frame}");
}


fn chain_at(seq: u64) -> Chain {
    Chain {
        ok: true,
        head: Some(Head {
            seq,
            hash: format!("h{seq}"),
            at: String::new(),
        }),
        ..Chain::default()
    }
}

fn appended_at(seq: u64) -> Value {
    json!({"type": APPENDED, "entries": [], "chain": chain_at(seq)})
}

fn snapshot_head(rt: &mut AuditRuntime, watcher: ClientId) -> u64 {
    let frame = rt.attached(watcher).to_watcher.remove(0);
    frame["chain"]["head"]["seq"].as_u64().unwrap_or(0)
}

#[test]
fn a_snapshot_never_carries_a_head_below_a_frame_already_sent() {
    // the keeper's cache is empty (head 0), one entry behind the live log
    // the appended frame was built from
    let mut rt = runtime();
    rt.output(appended_at(120));
    assert_eq!(snapshot_head(&mut rt, 1), 120);
    let started = rt.started(2);
    assert_eq!(started[0].payload["chain"]["head"]["seq"], 120);
}

#[test]
fn a_snapshot_follows_the_newest_frame_so_a_real_cut_back_still_shows() {
    let mut rt = runtime();
    rt.output(appended_at(100));
    rt.output(appended_at(120));
    assert_eq!(snapshot_head(&mut rt, 1), 120);
    // a log that really went back: its live frames say so, and so does
    // the snapshot (the alarm's answer is the live head, never a stale one)
    rt.output(appended_at(5));
    assert_eq!(snapshot_head(&mut rt, 1), 5);
}

#[test]
fn an_answer_frame_moves_the_snapshot_head_too() {
    let mut rt = runtime();
    let page = json!({"type": ANSWER, "client": 4,
        "frame": {"type": "audit-page", "entries": [], "chain": chain_at(130)}});
    rt.output(page);
    assert_eq!(snapshot_head(&mut rt, 1), 130);
}

#[test]
fn a_cut_back_shows_even_when_the_cache_is_above_the_live_frame() {
    // cache at 120, the newest live frame at 5: the snapshot says 5
    assert_eq!(head_seq(&fresher(Some(&chain_at(5)), chain_at(120))), 5);
    // cache behind the frame: the frame's
    assert_eq!(head_seq(&fresher(Some(&chain_at(120)), chain_at(100))), 120);
    // no frame yet: the cache's
    assert_eq!(head_seq(&fresher(None, chain_at(120))), 120);
}
