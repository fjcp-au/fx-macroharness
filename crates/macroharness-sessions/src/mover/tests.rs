//! The mover runtime alone, and its launch.

use serde_json::json;

use super::*;

fn hello() -> Value {
    json!({"type":"hello","version":"0.9.0","protocol":1,"interval_seconds":1.0})
}

fn held(id: &str, reason: &str) -> Value {
    json!({"type":"held","id":id,"path":format!("/m/a/.microbox/outbox/{id}"),"reason":reason})
}

fn microboxes(inbox: u32) -> Value {
    json!({"type":"microboxes","microboxes":[{"path":"/m/a","address":"a","state":"ok","waiting":0,"held":0,"inbox":inbox,"inbox_messages":[]}]})
}

#[test]
fn launch_runs_the_mover_over_the_root_in_the_root_at_the_harnesss_level() {
    let root = Path::new("/m");
    let launch = launch(root, ".", &Value::Null, "fx-macromail", "debug").unwrap();
    assert_eq!(
        launch,
        Launch {
            program: "fx-macromail".into(),
            args: vec![
                "run".into(),
                "-r".into(),
                "/m".into(),
                "--log-level".into(),
                "debug".into(),
            ],
            dir: root.to_path_buf(),
            env: vec![],
            pty: None,
        }
    );
    assert!(super::launch(root, ".", &json!({}), "x", "info").is_ok());
}

#[test]
fn launch_refuses_any_other_location_and_unknown_options() {
    let root = Path::new("/m");
    assert_eq!(
        launch(root, "ms", &Value::Null, "x", "info").unwrap_err(),
        "a mover session's location is the macrospace root (\".\"), not \"ms\""
    );
    let err = launch(root, ".", &json!({"interval":3}), "x", "info").unwrap_err();
    assert!(err.starts_with("bad mover start payload"), "{err}");
}

#[test]
fn every_line_goes_to_every_watcher_whole() {
    let mut mover = Mover::new();
    for line in [
        hello(),
        microboxes(0),
        held("m1.md", "unknown-address"),
        json!({"type":"error","message":"x"}),
        json!({"type":"newer","extra":[1]}),
        json!({"type":"bye"}),
    ] {
        assert_eq!(
            mover.output(line.clone()),
            Outcome {
                deliveries: vec![Delivery {
                    to: Route::All,
                    payload: line
                }],
                to_instance: vec![],
            }
        );
    }
}

#[test]
fn a_late_watcher_gets_hello_the_latest_report_and_what_is_still_held() {
    let mut mover = Mover::new();
    assert_eq!(mover.attached(1), Catchup::default(), "nothing said yet");

    mover.output(hello());
    mover.output(microboxes(0));
    mover.output(held("m1.md", "unknown-address"));
    mover.output(held("m2.md", "bad-envelope"));
    mover.output(held("m3.md", "collision"));
    mover.output(microboxes(2));
    // m1's reason changes: it keeps its place, with the new line
    mover.output(held("m1.md", "recipient-down"));
    mover.output(json!({"type":"delivered","id":"m2.md","from":"a","to":"b"}));
    mover.output(json!({"type":"withdrawn","id":"m3.md","path":"/m/a/.microbox/outbox/m3.md"}));
    mover.output(held("m4.md", "io-error"));
    mover.output(json!({"type":"error","message":"not state"}));

    assert_eq!(
        mover.attached(2),
        Catchup {
            to_watcher: vec![
                hello(),
                microboxes(2),
                held("m1.md", "recipient-down"),
                held("m4.md", "io-error"),
            ],
            to_instance: vec![],
        }
    );
    assert!(mover.detached(2).is_empty());
}

#[test]
fn requests_go_down_as_sent_and_anything_typeless_is_refused() {
    let mut mover = Mover::new();
    assert_eq!(
        mover.input(1, &json!({"type":"collect-deliver"})),
        Ok(Forward {
            line: Some(r#"{"type":"collect-deliver"}"#.into()),
            resolved: None,
            deliveries: vec![]
        })
    );
    assert_eq!(
        mover
            .input(1, &json!({"type":"restart","extra":true}))
            .unwrap()
            .line,
        Some(r#"{"type":"restart","extra":true}"#.into())
    );
    for bad in [json!("restart"), json!({"kind":"restart"}), json!(null)] {
        assert_eq!(
            mover.input(1, &bad).unwrap_err(),
            "a mover request is a JSON object with a `type`"
        );
    }
}

#[test]
fn the_summary_counts_what_is_held() {
    let mut mover = Mover::new();
    assert_eq!(mover.summary(), Some(json!({"held":0})));
    mover.output(held("m1.md", "unknown-address"));
    mover.output(held("m2.md", "collision"));
    mover.output(held("m1.md", "recipient-down"));
    assert_eq!(mover.summary(), Some(json!({"held":2})));
    mover.output(json!({"type":"delivered","id":"m2.md","from":"a","to":"b"}));
    assert_eq!(mover.summary(), Some(json!({"held":1})));
}
