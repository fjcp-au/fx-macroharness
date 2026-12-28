use super::*;
use serde_json::json;

const A: ClientId = 1;
const B: ClientId = 2;

fn prompt() -> Value {
    json!({"type":"prompt","percent":3,"time":"t","provider":"p","conversation":"t","cache_expires_at":null})
}

fn approve() -> Value {
    json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""})
}

fn shell() -> Value {
    json!({"type":"shell","command":"ls","shared":false,"cwd":"."})
}

fn hello(features: &[&str]) -> Value {
    json!({"type":"hello","protocol":2,"version":"1.69.0","features":features})
}

/// a MICA that answers replay requests
fn replaying() -> Agent {
    let mut agent = Agent::new();
    agent.output(hello(&["replay-requests", "live-entries"]));
    agent
}

fn all(payload: Value) -> Outcome {
    to(Route::All, payload)
}

fn to(route: Route, payload: Value) -> Outcome {
    Outcome {
        deliveries: vec![Delivery { to: route, payload }],
        to_instance: vec![],
    }
}

fn begin(reason: &str, tag: Option<&str>) -> Value {
    let mut line =
        json!({"type":"history-begin","conversation":"2026-11-07-101010+1100","reason":reason});
    if let Some(tag) = tag {
        line["tag"] = json!(tag);
    }
    line
}

fn history(seq: u64) -> Value {
    json!({"type":"history","entry":{"kind":"user","seq":seq,"at":"2026-11-07T10:10:10+11:00","text":"hi"}})
}

fn done() -> Value {
    json!({"type":"history-done","omitted":0})
}

fn line(text: &str) -> Value {
    json!({"type":"line","text":text})
}

// --- launch

#[test]
fn launch_runs_mica_in_the_microspace_with_its_conversation() {
    let ms = tempfile::tempdir().unwrap();
    std::fs::create_dir(ms.path().join(".microspace")).unwrap();

    let fresh = launch(ms.path(), &Value::Null, "fx-microharness", false).unwrap();
    assert_eq!(fresh.program, "fx-microharness");
    assert_eq!(fresh.args, ["-"]);
    assert_eq!(fresh.dir, ms.path());

    let resumed = launch(
        ms.path(),
        &json!({"conversation":"ui-split","provider":"claude","name":"scout","role":"review"}),
        "mica",
        false,
    )
    .unwrap();
    assert_eq!(
        resumed.args,
        ["ui-split"],
        "a resumed conversation keeps its own name, pin, starter and role"
    );

    let pinned = launch(
        ms.path(),
        &json!({"provider":"claude","model":"opus","name":"scout","starter":"arch/arch","role":"review"}),
        "mica",
        false,
    )
    .unwrap();
    assert_eq!(
        pinned.args,
        [
            "--name",
            "scout",
            "--pin-provider",
            "claude",
            "--pin-model",
            "opus",
            "--starter",
            "arch/arch",
            "--role",
            "review",
            "-"
        ]
    );
}

#[test]
fn launch_refuses_what_is_no_microspace_and_unknown_options() {
    let plain = tempfile::tempdir().unwrap();
    let err = launch(plain.path(), &Value::Null, "mica", false).unwrap_err();
    assert!(err.contains("is not a microspace"), "{err}");

    std::fs::create_dir(plain.path().join(".microspace")).unwrap();
    let err = launch(plain.path(), &json!({"conversaton":"x"}), "mica", false).unwrap_err();
    assert!(err.starts_with("bad agent start payload"), "{err}");
}

#[test]
fn an_anonymous_launch_passes_the_flag_and_opens_a_plain_folder() {
    let plain = tempfile::tempdir().unwrap();
    std::fs::create_dir(plain.path().join("docs")).unwrap();
    let fresh = launch(plain.path(), &Value::Null, "mica", true).unwrap();
    assert_eq!(fresh.args, ["--anonymous", "-"]);
    assert_eq!(fresh.dir, plain.path());
    let resumed = launch(
        plain.path(),
        &json!({"conversation":"tabs","cwd":"docs"}),
        "mica",
        true,
    )
    .unwrap();
    assert_eq!(resumed.args, ["--anonymous", "--cwd", "docs", "tabs"]);
    let err = launch(plain.path(), &json!({"cwd":".."}), "mica", true).unwrap_err();
    assert_eq!(err, "cwd \"..\" is outside the folder");

    // a microspace too: it opens as itself, flag or not
    std::fs::create_dir(plain.path().join(".microspace")).unwrap();
    let ms = launch(plain.path(), &json!({"provider":"claude"}), "mica", true).unwrap();
    assert_eq!(ms.args, ["--anonymous", "--pin-provider", "claude", "-"]);
}

#[test]
fn launch_runs_mica_at_the_root_with_cwd_inside_the_microspace_alone() {
    let top = tempfile::tempdir().unwrap();
    let ms = top.path().join("ms");
    std::fs::create_dir_all(ms.join(".microspace")).unwrap();
    std::fs::create_dir_all(ms.join("docs/deep")).unwrap();
    std::fs::create_dir_all(top.path().join("outside")).unwrap();
    std::fs::write(ms.join("file"), "").unwrap();
    std::os::unix::fs::symlink(top.path().join("outside"), ms.join("escape")).unwrap();
    std::os::unix::fs::symlink(ms.join("docs"), ms.join("within")).unwrap();

    // MICA runs at the root, told its starting directory relative to it
    let started = launch(
        &ms,
        &json!({"cwd":"docs/deep","provider":"claude"}),
        "mica",
        false,
    )
    .unwrap();
    assert_eq!(started.dir, ms);
    assert_eq!(
        started.args,
        ["--pin-provider", "claude", "--cwd", "docs/deep", "-"]
    );
    let resumed = launch(
        &ms,
        &json!({"cwd":"docs","conversation":"tabs"}),
        "mica",
        false,
    )
    .unwrap();
    assert_eq!(resumed.args, ["--cwd", "docs", "tabs"]);
    let plain = launch(&ms, &json!({}), "mica", false).unwrap();
    assert_eq!(plain.args, ["-"], "no cwd, no flag");

    let cwd = |cwd: &str| {
        launch(&ms, &json!({ "cwd": cwd }), "mica", false).map(|it| {
            assert_eq!(it.dir, ms);
            it.args[1].clone()
        })
    };
    assert_eq!(cwd("./docs/x/../deep/").unwrap(), "docs/deep");
    assert_eq!(cwd(".").unwrap(), ".");
    for outside in ["..", "../outside", "/tmp", "docs/../.."] {
        assert_eq!(
            cwd(outside).unwrap_err(),
            format!("cwd {outside:?} is outside the microspace")
        );
    }
    // no link is followed, whether it leads out or stays within
    for linked in ["escape", "within", "within/x"] {
        let err = cwd(linked).unwrap_err();
        assert!(
            err.starts_with(&format!("cwd {linked:?} is outside the microspace: "))
                && err.contains("is a link (to "),
            "{err}"
        );
    }
    for missing in ["nope", "file"] {
        assert_eq!(
            cwd(missing).unwrap_err(),
            format!("cwd {missing:?} is not a directory in the microspace")
        );
    }
}

#[test]
fn a_tier_replaces_the_pinned_pair_and_is_passed_only_when_given() {
    let ms = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ms.path().join(".microspace")).unwrap();
    let pair = json!({"provider":"claude","model":"opus"});
    // as today, with no tier: an older MICA is never told `--tier`
    let old = launch(ms.path(), &pair, "mica", false).unwrap();
    assert_eq!(
        old.args,
        ["--pin-provider", "claude", "--pin-model", "opus", "-"]
    );
    // with one, the pair MICA resolved for an older harness is dropped
    let mut tiered = pair.clone();
    tiered["tier"] = "medium".into();
    let new = launch(ms.path(), &tiered, "mica", false).unwrap();
    assert_eq!(new.args, ["--tier", "medium", "-"]);
    // a tier name is passed as given, never checked or mapped: MICA resolves it
    for name in ["large", "small", "tiny", "my-own"] {
        tiered["tier"] = name.into();
        let named = launch(ms.path(), &tiered, "mica", false).unwrap();
        assert_eq!(named.args, ["--tier", name, "-"]);
    }
    // an empty tier is none: the pair stands, no `--tier ""`
    let mut empty = pair.clone();
    empty["tier"] = "".into();
    assert_eq!(
        launch(ms.path(), &empty, "mica", false).unwrap().args,
        old.args
    );
    // a resumed conversation keeps its own pin: one pinned `small` (Sonnet)
    // before the tiers moved is passed no tier or pair, so MICA's migration of
    // its `meta.json` (to `medium`) decides, and it runs Sonnet as before
    tiered["tier"] = "small".into();
    tiered["conversation"] = "tabs".into();
    let resumed = launch(ms.path(), &tiered, "mica", false).unwrap();
    assert_eq!(resumed.args, ["tabs"]);
}

#[test]
fn a_home_is_checked_as_a_cwd_is_and_passed_only_when_given() {
    let top = tempfile::tempdir().unwrap();
    let ms = top.path().join("ms");
    std::fs::create_dir_all(ms.join(".microspace")).unwrap();
    std::fs::create_dir_all(ms.join("docs/deep")).unwrap();
    std::fs::write(ms.join("file"), "").unwrap();
    let home = |home: &str| launch(&ms, &json!({ "home": home }), "mica", false);
    assert_eq!(
        home("./docs/deep/").unwrap().args,
        ["--home", "docs/deep", "-"]
    );
    assert_eq!(
        launch(
            &ms,
            &json!({"home":"docs","cwd":"docs/deep","conversation":"tabs"}),
            "mica",
            false
        )
        .unwrap()
        .args,
        ["--cwd", "docs/deep", "--home", "docs", "tabs"]
    );
    for outside in ["..", "/tmp"] {
        assert_eq!(
            home(outside).unwrap_err(),
            format!("home {outside:?} is outside the microspace")
        );
    }
    assert_eq!(
        home("file").unwrap_err(),
        "home \"file\" is not a directory in the microspace"
    );
    let plain = launch(&ms, &json!({"cwd":"docs"}), "mica", false).unwrap();
    assert!(
        !plain.args.iter().any(|arg| arg == "--home"),
        "none given, none passed"
    );
}

#[test]
fn a_new_agent_on_a_file_passes_its_path_and_view_and_a_resumed_one_neither() {
    let top = tempfile::tempdir().unwrap();
    let ms = top.path().join("ms");
    std::fs::create_dir_all(ms.join(".microspace")).unwrap();
    let start = |payload: Value| launch(&ms, &payload, "mica", false);
    assert_eq!(
        start(json!({"file": "./docs/a.md", "view": "editor"}))
            .unwrap()
            .args,
        ["--file", "docs/a.md", "--view", "editor", "-"]
    );
    for outside in ["..", "/tmp/a.md", "."] {
        assert_eq!(
            start(json!({ "file": outside, "view": "viewer" })).unwrap_err(),
            format!("file {outside:?} is outside the microspace")
        );
    }
    // both or neither, as MICA takes them
    for alone in [json!({"view": "viewer"}), json!({"file": "docs/a.md"})] {
        assert_eq!(start(alone).unwrap_err(), "a file and a view go together");
    }
    // a resumed conversation keeps the file it is attached to
    assert_eq!(
        start(json!({"file": "docs/a.md", "view": "viewer", "conversation": "tabs"}))
            .unwrap()
            .args,
        ["tabs"]
    );
}

// --- gates

#[test]
fn the_first_answer_wins_and_later_ones_are_refused() {
    let mut agent = Agent::new();
    assert_eq!(agent.output(prompt()), all(prompt()));

    let first = agent.input(A, &line("hi")).unwrap();
    assert_eq!(
        first,
        Forward {
            line: Some(r#"{"type":"line","text":"hi"}"#.into()),
            resolved: Some(("prompt".into(), Route::All)),
            deliveries: vec![]
        }
    );
    let err = agent.input(B, &line("me too")).unwrap_err();
    assert_eq!(err, "the `prompt` gate was already answered");
}

#[test]
fn an_open_approval_or_question_is_an_ask_by_its_own_id() {
    let mut agent = Agent::new();
    assert_eq!(agent.asking(), None);
    agent.output(prompt());
    assert_eq!(agent.asking(), None, "a prompt asks nothing");
    agent.output(approve());
    let approval = agent.asking().unwrap();
    assert_eq!(
        approval.subject.as_deref(),
        Some("run-shell-unsandboxed: ls")
    );
    agent
        .input(A, &json!({"type":"decision","answer":"n"}))
        .unwrap();
    assert_eq!(agent.asking(), None, "answered");
    agent.output(json!({"type":"reply","request":"which?"}));
    let question = agent.asking().unwrap();
    assert_eq!(question.subject, None);
    assert_ne!(question.id, approval.id);

    // the ids count on from the time the session started, so a harness
    // run later never repeats one
    std::thread::sleep(std::time::Duration::from_millis(10));
    let later = Agent::new();
    assert!(later.gates_seen > question.id.parse::<u64>().unwrap());
}

#[test]
fn decide_answers_the_open_approval_by_its_id_alone() {
    let mut agent = Agent::new();
    assert_eq!(
        agent.decide("1", Decision::Approve).unwrap_err(),
        "no approval 1 in this session"
    );
    agent.output(approve());
    let first = agent.asking().unwrap().id;
    assert_eq!(
        agent.decide("soon", Decision::Approve).unwrap_err(),
        "no approval soon in this session"
    );
    let newer = (first.parse::<u64>().unwrap() + 1).to_string();
    assert_eq!(
        agent.decide(&newer, Decision::Approve).unwrap_err(),
        format!("no approval {newer} in this session")
    );
    assert_eq!(
        agent.decide(&first, Decision::Approve).unwrap(),
        Forward {
            line: Some(r#"{"type":"decision","answer":"y"}"#.into()),
            resolved: Some(("approve".into(), Route::All)),
            deliveries: vec![]
        }
    );
    assert_eq!(
        agent.decide(&first, Decision::Deny).unwrap_err(),
        format!("the approval {first} was already answered")
    );

    // a newer ask replaced it: a late answer reaches neither
    agent.output(approve());
    let second = agent.asking().unwrap().id;
    assert_eq!(
        agent.decide(&first, Decision::Deny).unwrap_err(),
        format!("the approval {first} is over: the session has asked again since")
    );
    let denied = agent.decide(&second, Decision::Deny).unwrap();
    assert_eq!(
        denied.line.as_deref(),
        Some(r#"{"type":"decision","answer":"n"}"#)
    );

    // a question is no approval
    agent.output(json!({"type":"reply","request":"which?"}));
    let question = agent.asking().unwrap().id;
    assert_eq!(
        agent.decide(&question, Decision::Approve).unwrap_err(),
        format!("no approval {question} in this session")
    );
}

fn approve_offering(host: &str) -> Value {
    json!({"type":"approve","command":"chrome-read-unsandboxed: https://docs.rs/serde","detail":"","read_pass_host":host})
}

#[test]
fn the_read_pass_host_reaches_the_watchers_as_the_approval_carried_it() {
    for host in ["docs.rs", ""] {
        let mut agent = Agent::new();
        let outcome = agent.output(approve_offering(host));
        assert_eq!(outcome.deliveries.len(), 1);
        assert_eq!(outcome.deliveries[0].payload["read_pass_host"], host);
        assert!(outcome.deliveries[0].payload["ask"].is_string());
    }
    // one that offers none is relayed without the field
    let mut agent = Agent::new();
    let outcome = agent.output(approve());
    assert_eq!(outcome.deliveries[0].payload.get("read_pass_host"), None);
}

#[test]
fn decide_read_pass_answers_r_when_the_approval_offered_it() {
    // an empty host (the `chrome-tabs` prompt) is an offer too
    for host in ["docs.rs", ""] {
        let mut agent = Agent::new();
        agent.output(approve_offering(host));
        let ask = agent.asking().unwrap().id;
        assert_eq!(
            agent.decide(&ask, Decision::ReadPass).unwrap(),
            Forward {
                line: Some(r#"{"type":"decision","answer":"r"}"#.into()),
                resolved: Some(("approve".into(), Route::All)),
                deliveries: vec![]
            }
        );
        assert_eq!(
            agent.decide(&ask, Decision::ReadPass).unwrap_err(),
            format!("the approval {ask} was already answered")
        );
    }
}

#[test]
fn decide_read_pass_is_refused_when_the_approval_offered_none() {
    let mut agent = Agent::new();
    agent.output(approve());
    let ask = agent.asking().unwrap().id;
    assert_eq!(
        agent.decide(&ask, Decision::ReadPass).unwrap_err(),
        format!("the approval {ask} offers no read pass: answer approve or deny")
    );
    // the refusal leaves the approval open to a plain answer
    assert_eq!(agent.asking().unwrap().id, ask);
    assert_eq!(
        agent
            .decide(&ask, Decision::Approve)
            .unwrap()
            .line
            .as_deref(),
        Some(r#"{"type":"decision","answer":"y"}"#)
    );
}

#[test]
fn decide_five_minutes_answers_5_bound_to_its_ask() {
    let mut agent = Agent::new();
    agent.output(approve());
    let first = agent.asking().unwrap().id;
    assert_eq!(
        agent.decide(&first, Decision::FiveMinutes).unwrap(),
        Forward {
            line: Some(r#"{"type":"decision","answer":"5"}"#.into()),
            resolved: Some(("approve".into(), Route::All)),
            deliveries: vec![]
        }
    );
    // an old ask id never lands on the next gate
    agent.output(approve());
    let second = agent.asking().unwrap().id;
    assert_ne!(first, second);
    assert_eq!(
        agent.decide(&first, Decision::FiveMinutes).unwrap_err(),
        format!("the approval {first} is over: the session has asked again since")
    );
    assert_eq!(agent.asking().unwrap().id, second);
}

/// 110913 (051041): `five-minutes` at a gate that opens no pass (a read
/// pass offered, a Chrome tool's, a pacing change's, a toolbox's gated line)
/// approves that call alone: it gives less than was clicked, never more
#[test]
fn decide_five_minutes_at_a_gate_with_no_pass_approves_that_call_alone() {
    let chrome_act =
        json!({"type":"approve","command":"chrome-act-unsandboxed: click on docs.rs","detail":""});
    let set_pacing = json!({"type":"approve","command":"set-pacing: economy","detail":""});
    // MICA 3.74's ask for a toolbox's gated line (113452)
    let toolbox_pacing = json!({"type":"approve","command":r#"set-pacing --- pacing-set {"override":"maximum","for":"reset"}"#,"detail":""});
    let toolbox_nominate = json!({"type":"approve","command":r#"mail-recipient --- nominate {"agent":"notes"}"#,"detail":""});
    // the 13:07 click's: a tool's own y/N
    let toolbox_remember =
        json!({"type":"approve","command":"remember --- /remember x","detail":""});
    // 084763 (121341): the 20:07 and 20:18 clicks' gates, and the tier one's
    let toolbox_rename = json!({"type":"approve","command":"agent-rename --- /rename-agent current coord-code","detail":""});
    let toolbox_tier = json!({"type":"approve","command":"tier --- /tier large","detail":""});
    for request in [
        approve_offering("docs.rs"),
        approve_offering(""),
        chrome_act,
        set_pacing,
        toolbox_pacing,
        toolbox_nominate,
        toolbox_remember,
        toolbox_rename,
        toolbox_tier,
    ] {
        let mut agent = Agent::new();
        agent.output(request);
        let asked = agent.asking().unwrap();
        assert!(!asked.five_minutes);
        assert_eq!(
            agent.decide(&asked.id, Decision::FiveMinutes).unwrap(),
            Forward {
                line: Some(r#"{"type":"decision","answer":"y"}"#.into()),
                resolved: Some(("approve".into(), Route::All)),
                deliveries: vec![]
            }
        );
        assert!(agent.asking().is_none(), "answered");
    }
}

/// MICA's Chrome approval text before the tool-surface rename (item
/// 022606: `chrome-open-unsandboxed: ...`) and after it (`chrome-open: ...`,
/// the suffix dropped): `CHROME_PREFIX` matches both, so neither opens a pass
#[test]
fn chrome_prefix_matches_micas_approval_text_before_and_after_the_rename() {
    for tool in ["open", "read", "act", "screenshot", "tabs", "close"] {
        for command in [
            format!("chrome-{tool}-unsandboxed: open https://example.com/ (host example.com)"),
            format!("chrome-{tool}: open https://example.com/ (host example.com)"),
        ] {
            assert!(command.starts_with(CHROME_PREFIX), "{command}");
            let mut agent = Agent::new();
            agent.output(json!({"type":"approve","command":command,"detail":""}));
            assert!(!agent.asking().unwrap().five_minutes, "{command}");
        }
    }
}

#[test]
fn a_reply_must_match_the_open_gate() {
    let mut agent = Agent::new();
    let err = agent
        .input(A, &json!({"type":"decision","answer":"y"}))
        .unwrap_err();
    assert_eq!(err, "no gate is open for this `decision`");

    agent.output(approve());
    let err = agent.input(A, &line("y")).unwrap_err();
    assert_eq!(err, "a `line` doesn't answer the open `approve` gate");
    let ok = agent
        .input(A, &json!({"type":"decision","answer":"y"}))
        .unwrap();
    assert_eq!(ok.resolved, Some(("approve".into(), Route::All)));

    agent.output(json!({"type":"reply","request":"which?"}));
    assert!(agent
        .input(B, &json!({"type":"answer","text":"main"}))
        .is_ok());
}

#[test]
fn a_malformed_reply_is_refused() {
    let mut agent = Agent::new();
    agent.output(prompt());
    let err = agent.input(A, &json!({"type":"line"})).unwrap_err();
    assert!(err.starts_with("not a valid `line` reply"), "{err}");
    let err = agent.input(A, &json!(42)).unwrap_err();
    assert!(
        err.starts_with("an agent input is a MicroProtocol line"),
        "{err}"
    );
    let err = agent.input(A, &json!("hello")).unwrap_err();
    assert!(
        err.starts_with("an agent input is a MicroProtocol line"),
        "{err}"
    );
}

#[test]
fn interrupt_answers_any_open_gate_and_passes_with_none() {
    let mut agent = Agent::new();
    let bare = agent.input(A, &json!("interrupt")).unwrap();
    assert_eq!(
        bare,
        Forward {
            line: Some("interrupt".into()),
            resolved: None,
            deliveries: vec![]
        }
    );

    agent.output(approve());
    let typed = agent.input(A, &json!({"type":"interrupt"})).unwrap();
    assert_eq!(
        typed,
        Forward {
            line: Some(r#"{"type":"interrupt"}"#.into()),
            resolved: Some(("approve".into(), Route::All)),
            deliveries: vec![]
        }
    );

    agent.output(prompt());
    let ctrl_c = agent.input(B, &json!({"type":"interrupted"})).unwrap();
    assert_eq!(ctrl_c.resolved, Some(("prompt".into(), Route::All)));
}

#[test]
fn an_unknown_input_passes_through_untouched() {
    let mut agent = Agent::new();
    let newer = json!({"type":"frobnicate","n":12,"extra":{"b":1,"a":2}});
    let forward = agent.input(A, &newer).unwrap();
    assert_eq!(
        forward.line.as_deref().unwrap(),
        r#"{"type":"frobnicate","n":12,"extra":{"b":1,"a":2}}"#,
        "field order kept"
    );
    assert_eq!(forward.resolved, None);
}

#[test]
fn a_line_that_only_looks_like_a_gate_opens_none() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"prompt"}));
    assert!(agent.input(A, &line("x")).is_err());
}

// --- the shell gate

#[test]
fn the_shell_gate_goes_to_the_submitter_alone() {
    let mut agent = Agent::new();
    agent.output(prompt());
    agent.input(B, &line("$ls")).unwrap();
    assert_eq!(agent.output(shell()), to(Route::Only(B), shell()));

    let err = agent.input(A, &json!({"type":"eof"})).unwrap_err();
    assert_eq!(
        err,
        "the `shell` gate is for the watcher who submitted its line"
    );
    let cut = agent.input(A, &json!({"type":"interrupted"})).unwrap();
    assert_eq!(
        cut.resolved,
        Some(("shell".into(), Route::Only(B))),
        "an interrupt from anyone still cuts it short"
    );

    agent.output(prompt());
    agent.input(A, &line("$pwd")).unwrap();
    agent.output(shell());
    let ran = agent
        .input(
            A,
            &json!({"type":"shell","command":"pwd","output":"/x\n","code":0}),
        )
        .unwrap();
    assert_eq!(ran.resolved, Some(("shell".into(), Route::Only(A))));
}

#[test]
fn a_shell_gate_whose_submitter_has_gone_runs_nowhere() {
    let mut agent = Agent::new();
    agent.output(prompt());
    agent.input(B, &line("$ls")).unwrap();
    assert!(agent.detached(B).is_empty());
    let outcome = agent.output(shell());
    assert_eq!(
        outcome,
        Outcome {
            deliveries: vec![],
            to_instance: vec![r#"{"type":"eof"}"#.into()]
        }
    );
    assert!(
        agent.input(A, &json!({"type":"eof"})).is_err(),
        "already answered"
    );
}

#[test]
fn the_submitter_leaving_with_its_shell_gate_open_answers_it_eof() {
    let mut agent = Agent::new();
    agent.output(prompt());
    agent.input(B, &line("$ls")).unwrap();
    agent.output(shell());
    assert!(agent.detached(A).is_empty(), "not A's gate");
    assert_eq!(agent.detached(B), [r#"{"type":"eof"}"#]);
    assert!(agent.detached(B).is_empty(), "answered once");
}

#[test]
fn a_late_watcher_is_never_shown_someone_elses_shell_gate() {
    let mut agent = Agent::new();
    agent.output(prompt());
    agent.input(A, &line("$ls")).unwrap();
    agent.output(shell());
    assert!(agent.attached(B).to_watcher.is_empty());
}

// --- last values and catch-up

#[test]
fn a_late_watcher_gets_the_last_values_in_order_then_its_replay() {
    let mut agent = Agent::new();
    let old = hello(&[]);
    agent.output(json!({"type":"title","activity":"working"}));
    agent.output(json!({"type":"cwd-changed","cwd":"."}));
    agent.output(old.clone());
    agent.output(json!({"type":"provider-changed","name":"one"}));
    agent.output(json!({"type":"provider-changed","name":"two","tier":"small"}));
    agent.output(
        json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-07-101010+1100"}),
    );
    agent.output(json!({"type":"cwd-changed","cwd":"docs","home":"docs"}));
    agent.output(json!({"type":"agent-progress","progress":{"done":1,"at":"x"}}));
    agent.output(json!({"type":"agent-progress"}));
    agent.output(json!({"type":"answer","text":"not state"}));
    agent.output(json!({"type":"title","activity":"idle"}));
    agent.output(prompt());

    let expected = vec![
        old,
        // whole lines: the tier and the home reach a late watcher too
        json!({"type":"provider-changed","name":"two","tier":"small"}),
        json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-07-101010+1100"}),
        json!({"type":"cwd-changed","cwd":"docs","home":"docs"}),
        json!({"type":"agent-progress"}),
        json!({"type":"title","activity":"idle"}),
    ];
    // the open gate comes after the replay
    assert_eq!(
        agent.attached(B),
        Catchup {
            to_watcher: expected,
            to_instance: vec![r#"{"type":"replay","tag":"maha-1"}"#.into()]
        }
    );
}

#[test]
fn before_micas_hello_a_watcher_gets_no_replay_and_the_gate_at_once() {
    let mut agent = Agent::new();
    agent.output(prompt());
    assert_eq!(
        agent.attached(B),
        Catchup {
            to_watcher: vec![prompt()],
            to_instance: vec![]
        }
    );
}

#[test]
fn a_late_watcher_gets_its_replay_then_the_gate() {
    let mut agent = replaying();
    agent.output(prompt());
    let catchup = agent.attached(B);
    assert_eq!(
        catchup.to_watcher,
        [hello(&["replay-requests", "live-entries"])]
    );
    assert_eq!(catchup.to_instance, [r#"{"type":"replay","tag":"maha-1"}"#]);

    let begin_out = agent.output(begin("request", Some("maha-1")));
    assert_eq!(
        begin_out,
        to(Route::Only(B), begin("request", None)),
        "the harness's tag is taken off"
    );
    assert_eq!(agent.output(history(4)), to(Route::Only(B), history(4)));
    let done_out = agent.output(done());
    assert_eq!(
        done_out.deliveries,
        [
            Delivery {
                to: Route::Only(B),
                payload: done()
            },
            Delivery {
                to: Route::Only(B),
                payload: prompt()
            }
        ]
    );
    // live again
    assert_eq!(
        agent.output(json!({"type":"thinking-dot"})),
        all(json!({"type":"thinking-dot"}))
    );
}

#[test]
fn a_gate_answered_or_replaced_during_the_replay_is_not_given_after_it() {
    let mut agent = replaying();
    agent.output(prompt());
    agent.attached(B);
    agent.input(A, &line("go")).unwrap();
    agent.output(begin("request", Some("maha-1")));
    assert_eq!(
        agent.output(done()).deliveries.len(),
        1,
        "the answered prompt isn't given"
    );

    agent.output(prompt());
    agent.attached(B);
    agent.input(A, &line("again")).unwrap();
    agent.output(prompt()); // a new prompt B sees live
    agent.output(begin("request", Some("maha-2")));
    assert_eq!(
        agent.output(done()).deliveries.len(),
        1,
        "nor an old one in place of the new"
    );
}

#[test]
fn a_watchers_own_replay_requests_are_retagged_and_its_tag_restored() {
    let mut agent = replaying();
    let more = json!({"type":"replay-more","before":15,"count":4,"conversation":"2026-11-07-101010+1100","tag":"scroll-1"});
    let forward = agent.input(A, &more).unwrap();
    assert_eq!(
        forward,
        Forward { line: Some(r#"{"type":"replay-more","before":15,"count":4,"conversation":"2026-11-07-101010+1100","tag":"maha-1"}"#.into()), resolved: None, deliveries: vec![] }
    );
    let untagged = agent.input(B, &json!({"type":"replay"})).unwrap();
    assert_eq!(
        untagged.line.as_deref().unwrap(),
        r#"{"type":"replay","tag":"maha-2"}"#
    );

    // the brackets may come in either order; each goes home with its own tag
    assert_eq!(
        agent.output(begin("request", Some("maha-2"))),
        to(Route::Only(B), begin("request", None))
    );
    agent.output(done());
    assert_eq!(
        agent.output(begin("more", Some("maha-1"))),
        to(Route::Only(A), begin("more", Some("scroll-1")))
    );
    assert_eq!(agent.output(history(11)), to(Route::Only(A), history(11)));
    assert_eq!(agent.output(done()), to(Route::Only(A), done()));

    let err = agent.input(A, &json!({"type":"replay-more"})).unwrap_err();
    assert!(
        err.starts_with("not a valid `replay-more` request"),
        "{err}"
    );
}

#[test]
fn untagged_brackets_go_to_everyone_there_when_they_began() {
    let mut agent = replaying();
    // a switch's replay, with B joining partway through
    assert_eq!(
        agent.output(begin("switch", None)),
        all(begin("switch", None))
    );
    assert_eq!(agent.output(history(1)), all(history(1)));
    let catchup = agent.attached(B);
    assert_eq!(catchup.to_instance, [r#"{"type":"replay","tag":"maha-1"}"#]);
    assert_eq!(
        agent.output(history(2)),
        to(Route::AllBut(vec![B]), history(2))
    );
    assert_eq!(agent.output(done()), to(Route::AllBut(vec![B]), done()));
    // then B's own, whole
    assert_eq!(
        agent.output(begin("request", Some("maha-1"))),
        to(Route::Only(B), begin("request", None))
    );
    agent.output(done());

    // the start bracket, and one with a tag the harness never made: everyone's
    assert_eq!(
        agent.output(begin("start", None)),
        all(begin("start", None))
    );
    agent.output(done());
    assert_eq!(
        agent.output(begin("request", Some("other"))),
        all(begin("request", Some("other")))
    );
}

#[test]
fn a_watcher_leaving_partway_through_a_bracket_is_forgotten() {
    let mut agent = replaying();
    agent.output(begin("switch", None));
    agent.attached(B);
    agent.attached(3);
    agent.detached(B);
    assert_eq!(
        agent.output(history(1)),
        to(Route::AllBut(vec![3]), history(1))
    );
    agent.detached(3);
    assert_eq!(agent.output(done()), all(done()));
}

#[test]
fn routes_say_who_they_include() {
    assert!(Route::All.includes(A));
    assert!(Route::Only(A).includes(A) && !Route::Only(A).includes(B));
    assert!(Route::AllBut(vec![A]).includes(B) && !Route::AllBut(vec![A]).includes(A));
}

#[test]
fn the_summary_reads_the_state_from_micas_title() {
    let mut agent = Agent::new();
    assert_eq!(bare(&agent), Some(json!({})));
    for (activity, state) in [
        ("working", "working"),
        ("idle", "idle"),
        ("away", "paused"),
        ("question", "waiting"),
        ("approval", "approval"),
    ] {
        agent.output(json!({"type":"title","activity":activity}));
        assert_eq!(
            bare(&agent),
            Some(json!({"state":state,"activity":activity}))
        );
    }
    // an activity newer than this harness: MICA is up, so working
    agent.output(json!({"type":"title","activity":"dreaming"}));
    assert_eq!(bare(&agent).unwrap()["state"], json!("working"));
}

#[test]
fn the_summary_copies_the_titles_step_until_a_title_without_one() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"title","activity":"working","step":"compacting"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"working","activity":"working","step":"compacting"}))
    );
    agent.output(json!({"type":"title","activity":"working"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"working","activity":"working"}))
    );
    // a step too long to be a token is left out
    let long = "x".repeat(10_000);
    agent.output(json!({"type":"title","activity":"working","step":long}));
    assert_eq!(bare(&agent).unwrap().get("step"), None);
}

#[test]
fn before_any_title_the_summary_reads_the_state_from_the_open_gate() {
    let mut agent = Agent::new();
    agent.output(prompt());
    assert_eq!(bare(&agent), Some(json!({"state":"idle","gate":"prompt"})));
    agent.output(approve());
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"approval","gate":"approve"}))
    );
    agent.output(json!({"type":"reply","request":"which?"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"waiting","gate":"reply"}))
    );
    // a title doesn't override the open question; once answered, it says it
    agent.output(json!({"type":"title","activity":"working"}));
    assert_eq!(bare(&agent).unwrap()["state"], json!("waiting"));
    agent
        .input(A, &json!({"type":"answer","text":"main"}))
        .unwrap();
    assert_eq!(bare(&agent).unwrap()["state"], json!("working"));
}

#[test]
fn an_open_approval_or_question_wins_over_micas_working_title() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"title","activity":"working"}));
    agent.output(approve());
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"approval","activity":"working","gate":"approve"}))
    );
    agent
        .input(A, &json!({"type":"decision","answer":"y"}))
        .unwrap();
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"working","activity":"working"}))
    );

    agent.output(json!({"type":"reply","request":"which?"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"state":"waiting","activity":"working","gate":"reply"}))
    );
    agent
        .input(A, &json!({"type":"answer","text":"main"}))
        .unwrap();
    assert_eq!(bare(&agent).unwrap()["state"], json!("working"));

    // a prompt doesn't: the title says idle or away
    agent.output(json!({"type":"title","activity":"away"}));
    agent.output(prompt());
    assert_eq!(bare(&agent).unwrap()["state"], json!("paused"));
}

#[test]
fn the_summary_names_the_conversation_provider_and_cwd() {
    let mut agent = Agent::new();
    agent.output(
        json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-07-101010+1100"}),
    );
    agent.output(json!({"type":"provider-changed","name":"one"}));
    agent.output(json!({"type":"provider-changed","name":"two"}));
    agent.output(json!({"type":"cwd-changed","cwd":"docs"}));
    assert_eq!(
        bare(&agent),
        Some(json!({
            "title": "tabs",
            "conversation": "2026-11-07-101010+1100",
            "provider": "two",
            "cwd": "docs",
        }))
    );
}

#[test]
fn the_summary_names_the_resolved_tier_and_the_home_from_the_latest_lines() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"provider-changed","name":"one","tier":"large"}));
    agent.output(json!({"type":"provider-changed","name":"two","tier":"small"}));
    agent.output(json!({"type":"cwd-changed","cwd":"docs/deep","home":"docs"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"provider":"two","tier":"small","cwd":"docs/deep","home":"docs"}))
    );
    // an older MICA's lines carry neither: the summary names neither
    agent.output(json!({"type":"provider-changed","name":"three"}));
    agent.output(json!({"type":"cwd-changed","cwd":"docs"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"three","cwd":"docs"})));
}

#[test]
fn the_summary_names_the_providers_display_name_and_model_and_drops_an_overlong_one() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"provider-changed","name":"claude",
        "display_name":"Claude","model":"claude-opus-5-5"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"provider":"claude","provider_display_name":"Claude",
            "model":"claude-opus-5-5"}))
    );
    // too long to be real: left out, the rest stands
    let long = "x".repeat(SUMMARY_TEXT_MAX + 1);
    agent.output(json!({"type":"provider-changed","name":"claude",
        "display_name":long,"model":"m"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"claude","model":"m"})));
    // an older MICA sends neither
    agent.output(json!({"type":"provider-changed","name":"claude"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"claude"})));
}

#[test]
fn the_summary_names_the_account_from_the_latest_line_and_none_when_it_is_left_out() {
    let mut agent = Agent::new();
    // the copy
    agent.output(json!({"type":"provider-changed","name":"one","account":"work"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"provider":"one","account":"work"}))
    );
    // the update after a switch
    agent.output(json!({"type":"provider-changed","name":"one","account":"home"}));
    assert_eq!(bare(&agent).unwrap()["account"], json!("home"));
    // the omission: a line with no account leaves none, not the stale one
    agent.output(json!({"type":"provider-changed","name":"two"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"two"})));
    // nothing but control characters is none too
    agent.output(json!({"type":"provider-changed","name":"two","account":"\u{1b}\u{7}"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"two"})));
}

#[test]
fn the_summary_says_whether_the_provider_reports_usage_as_the_latest_line_does() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"provider-changed","name":"claude-code-opus","usage_limits":true}));
    assert_eq!(
        bare(&agent),
        Some(json!({"provider":"claude-code-opus","usage_limits":true}))
    );
    agent.output(json!({"type":"provider-changed","name":"anthropic/opus","usage_limits":false}));
    assert_eq!(bare(&agent).unwrap()["usage_limits"], json!(false));
    // an older MICA says nothing, and nothing stale is kept; nor is a flag
    // that isn't a bool
    agent.output(json!({"type":"provider-changed","name":"claude-code"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"claude-code"})));
    agent.output(json!({"type":"provider-changed","name":"claude-code","usage_limits":"yes"}));
    assert_eq!(bare(&agent), Some(json!({"provider":"claude-code"})));
}

#[test]
fn the_summary_carries_the_emergency_flags_as_the_latest_line_does() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"provider-changed","name":"fireworks","emergency":true,"emergency_provider":"fireworks"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"provider":"fireworks","emergency":true,"emergency_provider":"fireworks"}))
    );
    // back: no `emergency`, the provider still offered
    agent.output(json!({"type":"provider-changed","name":"claude-code","emergency_provider":"fireworks"}));
    assert_eq!(
        bare(&agent),
        Some(json!({"provider":"claude-code","emergency_provider":"fireworks"}))
    );
    // a `false`, a flag that isn't a bool and an older MICA's line leave none
    for line in [
        json!({"type":"provider-changed","name":"claude-code","emergency":false}),
        json!({"type":"provider-changed","name":"claude-code","emergency":"yes"}),
        json!({"type":"provider-changed","name":"claude-code"}),
    ] {
        agent.output(line);
        assert_eq!(bare(&agent), Some(json!({"provider":"claude-code"})));
    }
}

#[test]
fn the_summary_keeps_only_a_valid_account_name() {
    let mut agent = Agent::new();
    // the longest valid name, and `default`, are kept as they are
    let longest = format!("a{}", "-9".repeat(15) + "z");
    assert_eq!(longest.len(), 32);
    for valid in ["default", "work-2", longest.as_str()] {
        agent.output(json!({"type":"provider-changed","name":"one","account":valid}));
        assert_eq!(bare(&agent).unwrap()["account"], json!(valid));
    }
    // anything else is left out, never cleaned up and shown
    let too_long = "a".repeat(33);
    for invalid in [
        "wo\u{1b}[31mrk\nplace",
        "user@host",
        "../../.ssh",
        "/home/someone/.claude",
        "work\u{202e}kcab",
        "\u{2066}work\u{2069}",
        "Work",
        "-work",
        "",
        too_long.as_str(),
    ] {
        agent.output(json!({"type":"provider-changed","name":"one","account":"work"}));
        agent.output(json!({"type":"provider-changed","name":"one","account":invalid}));
        assert_eq!(
            bare(&agent),
            Some(json!({"provider":"one"})),
            "{invalid:?}"
        );
    }
}

#[test]
fn the_summary_carries_the_agents_progress_until_it_is_cleared() {
    let mut agent = Agent::new();
    agent.output(json!({"type":"cwd-changed","cwd":"docs"}));
    let progress =
        json!({"done":3,"total":7,"label":"tests","at":"2026-11-22 13:20:00+08:00","newer":true});
    agent.output(json!({"type":"agent-progress","progress":progress}));
    assert_eq!(
        bare(&agent),
        Some(json!({"cwd": "docs", "progress": progress})),
        "as MICA sent it, undecoded"
    );
    // a late watcher gets it with the other last values
    assert!(agent
        .last_values_in_order()
        .contains(&json!({"type":"agent-progress","progress":progress})));

    agent.output(json!({"type":"agent-progress"}));
    assert_eq!(bare(&agent), Some(json!({"cwd": "docs"})), "cleared");
    agent.output(json!({"type":"agent-progress","progress":"not an object"}));
    assert_eq!(bare(&agent), Some(json!({"cwd": "docs"})));
}

#[test]
fn a_restart_line_holds_the_agent_until_its_new_hello() {
    for (text, restarting) in [
        ("/restart", true),
        ("  /restart now", true),
        ("/restarted", false),
        ("restart", false),
    ] {
        let mut agent = replaying();
        agent.output(prompt());
        agent.input(A, &line(text)).unwrap();
        assert_eq!(agent.restarting(), restarting, "{text}");
    }

    let mut agent = replaying();
    agent.output(prompt());
    agent.input(A, &line("/restart")).unwrap();
    // a watcher attaching meanwhile is asked no replay of a restarting MICA
    let outcome = agent.attached(B);
    assert!(outcome.to_instance.is_empty(), "{:?}", outcome.to_instance);
    // the new hello clears it, with the bracket and tags of the old process
    agent.output(hello(&["replay-requests"]));
    assert!(!agent.restarting());
}

#[test]
fn a_prompt_without_a_hello_ends_the_hold() {
    let mut agent = replaying();
    agent.output(prompt());
    agent.input(A, &line("/restart")).unwrap();
    assert!(agent.restarting());
    agent.output(prompt());
    assert!(!agent.restarting(), "MICA did not restart");
}

/// the summary without `output_at` (the clock sets it) and `pending` (its
/// own tests read it)
fn bare(agent: &Agent) -> Option<Value> {
    let mut summary = agent.summary();
    if let Some(fields) = summary.as_mut().and_then(Value::as_object_mut) {
        fields.remove("output_at");
        fields.remove("pending");
    }
    summary
}

fn at(hour: u32, minute: u32, second: u32) -> LocalTime {
    LocalTime {
        year: 2026,
        month: 11,
        day: 20,
        hour,
        minute,
        second,
        millis: 250,
        offset: 11 * 3600,
        epoch: 0,
    }
}

#[test]
fn the_summary_stamps_the_last_output_to_the_minute() {
    let mut agent = Agent::new();
    assert_eq!(agent.summary().unwrap().get("output_at"), None);
    agent.stamp_output(at(13, 5, 7));
    let first = agent.summary().unwrap();
    assert_eq!(first["output_at"], json!("2026-11-20T13:05:00+11:00"));
    // more lines within the minute leave the summary as it was
    agent.stamp_output(at(13, 5, 59));
    assert_eq!(agent.summary().unwrap(), first);
    agent.stamp_output(at(13, 6, 0));
    assert_eq!(
        agent.summary().unwrap()["output_at"],
        json!("2026-11-20T13:06:00+11:00")
    );
}

#[test]
fn any_output_line_stamps_it_but_a_history_replay_does_not() {
    let agent = replaying();
    let stamped = |agent: &Agent| agent.summary().unwrap().get("output_at").cloned();
    assert!(stamped(&agent).is_some(), "the hello is output");

    let mut agent = Agent::new();
    agent.output(begin("catch-up", None));
    agent.output(history(1));
    agent.output(done());
    assert_eq!(stamped(&agent), None);
    agent.output(json!({"type":"title","activity":"working"}));
    let at = stamped(&agent).expect("a title is output");
    let at = at.as_str().unwrap();
    // `2026-11-20T13:05:00+11:00`: the seconds are always 00
    assert_eq!(at.len(), 25, "{at}");
    assert_eq!(&at[16..19], ":00", "{at}");
}

#[test]
fn the_summary_names_an_open_approval_until_it_is_answered_or_micas_restart() {
    let mut agent = replaying();
    assert_eq!(agent.summary().unwrap().get("pending"), None);
    agent.output(approve());
    let ask = agent.asking().expect("an approval is asked").id;
    assert_eq!(
        agent.summary().unwrap()["pending"],
        json!({"command":"run-shell-unsandboxed: ls","ask":ask})
    );
    // answered: gone
    agent.decide(&ask, Decision::Approve).unwrap();
    assert_eq!(agent.summary().unwrap().get("pending"), None);

    // a question isn't an approval
    agent.output(json!({"type":"reply","request":"which?"}));
    assert_eq!(agent.summary().unwrap().get("pending"), None);

    // a restart clears an open one
    agent.output(approve());
    assert!(agent.summary().unwrap().get("pending").is_some());
    agent.output(prompt());
    agent.input(A, &line("/restart")).unwrap();
    agent.output(hello(&["replay-requests"]));
    assert_eq!(agent.summary().unwrap().get("pending"), None);
}

#[test]
fn the_summarys_free_text_is_clipped_to_one_short_line_and_the_events_stay_whole() {
    let mut agent = replaying();
    let many = "first line\nsecond\tline\n\n".repeat(500);
    let huge = "x".repeat(50_000);
    agent.output(json!({"type":"conversation-changed","id":many,"stamp":"2026-11-24-175500+0800"}));
    agent.output(json!({"type":"cwd-changed","cwd":huge}));
    let progress = json!({"done":1,"total":2,"label":many,"at":"2026-11-24 17:55:00+08:00"});
    let sent = json!({"type":"agent-progress","progress":progress});
    agent.output(sent.clone());
    let command = format!("run-shell-unsandboxed: {many}{huge}");
    let gate = agent
        .output(json!({"type":"approve","command":command,"detail":""}))
        .deliveries[0]
        .payload
        .clone();
    let summary = agent.summary().unwrap();

    let one_line = |value: &Value, starts: &str| {
        let text = value.as_str().unwrap();
        assert_eq!(text.chars().count(), SUMMARY_TEXT_MAX, "{text}");
        assert!(text.starts_with(starts), "{text}");
        assert!(text.ends_with('…'), "{text}");
        assert!(!text.contains(['\n', '\t']), "{text}");
        assert!(!text.contains("  "), "{text}");
    };
    one_line(&summary["title"], "first line second line first line");
    one_line(&summary["progress"]["label"], "first line second line");
    one_line(
        &summary["pending"]["command"],
        "run-shell-unsandboxed: first line",
    );
    assert_eq!(summary["progress"]["done"], 1, "the rest of progress kept");
    // a path too long to be real is left out (unknown), never cut
    assert_eq!(summary.get("cwd"), None);
    assert_eq!(summary["conversation"], "2026-11-24-175500+0800");

    // the watchers' lines are whole: the approval, and the last values a
    // late watcher gets
    assert_eq!(gate["command"], json!(command));
    assert!(agent.last_values_in_order().contains(&sent));

    // a key is never rewritten: whole, spaces and all, else left out
    agent.output(json!({"type":"conversation-changed","id":"t","stamp":"a  b\nc"}));
    assert_eq!(agent.summary().unwrap()["conversation"], "a  b\nc");
    agent.output(json!({"type":"conversation-changed","id":"t","stamp":huge}));
    assert_eq!(agent.summary().unwrap().get("conversation"), None);

    // short text is left as it was; a path at the limit is whole
    let longest = "/".repeat(SUMMARY_PATH_MAX);
    agent.output(json!({"type":"cwd-changed","cwd":longest}));
    assert_eq!(agent.summary().unwrap()["cwd"], json!(longest));
    agent.output(json!({"type":"cwd-changed","cwd":"docs/a b"}));
    agent.output(json!({"type":"conversation-changed","id":"tabs","stamp":"s"}));
    let summary = agent.summary().unwrap();
    assert_eq!(summary["cwd"], "docs/a b");
    assert_eq!(summary["title"], "tabs");
}

// --- a gate whose replay is late

/// the approval as the watchers get it (with its ask id)
fn approval_open(agent: &mut Agent) -> Value {
    agent.output(approve()).deliveries[0].payload.clone()
}

#[test]
fn a_late_replay_lets_the_gate_go_out_after_the_wait_and_again_after_it() {
    let mut agent = replaying();
    let gate = approval_open(&mut agent);
    let asked = Instant::now();
    agent.attached(B);
    let deadline = agent.deadline().expect("the gate waits for the replay");
    assert!(deadline >= asked + GATE_WAIT && deadline <= Instant::now() + GATE_WAIT);
    assert_eq!(agent.due(asked), [], "not yet");

    let late = Instant::now() + GATE_WAIT;
    assert_eq!(
        agent.due(late),
        [Delivery {
            to: Route::Only(B),
            payload: gate.clone()
        }]
    );
    assert_eq!(agent.deadline(), None, "once");
    assert_eq!(agent.due(late + GATE_WAIT), []);

    // the late replay still goes to B alone, and the same gate after it
    // (a front end holds one gate: this one again, not a second)
    assert_eq!(
        agent.output(begin("request", Some("maha-1"))),
        to(Route::Only(B), begin("request", None))
    );
    assert_eq!(
        agent.output(done()).deliveries,
        [
            Delivery {
                to: Route::Only(B),
                payload: done()
            },
            Delivery {
                to: Route::Only(B),
                payload: gate
            }
        ]
    );
}

#[test]
fn a_replay_on_time_leaves_nothing_due() {
    let mut agent = replaying();
    agent.output(prompt());
    agent.attached(B);
    agent.output(begin("request", Some("maha-1")));
    assert_eq!(
        agent.output(done()).deliveries.len(),
        2,
        "the replay's end and the gate"
    );
    assert_eq!(agent.deadline(), None);
    assert_eq!(agent.due(Instant::now() + GATE_WAIT * 2), []);
}

#[test]
fn a_gate_answered_while_its_replay_is_late_is_not_given() {
    let mut agent = replaying();
    agent.output(prompt());
    agent.attached(B);
    agent.input(A, &line("go")).unwrap();
    assert_eq!(agent.due(Instant::now() + GATE_WAIT), []);
    assert_eq!(agent.deadline(), None);
}

#[test]
fn a_gate_replaced_by_a_newer_one_while_its_replay_is_late_is_not_given() {
    let mut agent = replaying();
    agent.output(prompt());
    agent.attached(B);
    agent.input(A, &line("go")).unwrap();
    // the newer gate went to every watcher as it opened: B too
    approval_open(&mut agent);
    assert!(agent.deadline().is_some(), "still waiting on B's replay");
    assert_eq!(
        agent.due(Instant::now() + GATE_WAIT),
        [],
        "not the newer gate"
    );
    assert_eq!(agent.deadline(), None);
}

#[test]
fn a_watcher_that_left_is_given_nothing_late_and_its_replay_reaches_no_one_else() {
    let mut agent = replaying();
    agent.output(prompt());
    agent.attached(B);
    agent.detached(B);
    assert_eq!(agent.deadline(), None);
    assert_eq!(agent.due(Instant::now() + GATE_WAIT), []);
    assert_eq!(
        agent.output(begin("request", Some("maha-1"))),
        to(Route::Only(B), begin("request", None))
    );
}

#[test]
fn an_attach_with_no_gate_open_waits_for_nothing() {
    let mut agent = replaying();
    agent.attached(B);
    assert_eq!(agent.deadline(), None);
    // nor a watcher's own replay request
    agent.output(prompt());
    agent
        .input(B, &json!({"type":"replay","tag":"mine"}))
        .unwrap();
    assert_eq!(agent.deadline(), None);
}

#[test]
fn an_urgent_mail_line_is_the_agents_input_and_the_harnesss_passes_through() {
    let line = json!({"type":"urgent-mail","text":"[urgent mail]","ids":["m1"]});
    assert!(is_agent_input(&line));
    assert!(!is_agent_input(&json!({"type":"save"})));
    let mut agent = Agent::new();
    let forward = agent.input(HARNESS_INPUT, &line).unwrap();
    assert_eq!(forward.line, Some(line.to_string()));
}

#[test]
fn a_watchers_harness_only_lines_are_refused_and_never_reach_mica() {
    let mut agent = Agent::new();
    for line in [
        json!({"type":"harness","features":[],"version":"9"}),
        json!({"type":"editors","paths":["x"]}),
        json!({"type":"urgent-mail","ids":[]}),
        json!({"type":"place","place":null,"why":"off"}),
    ] {
        let err = agent.input(A, &line).unwrap_err();
        assert!(err.contains("the harness's own"), "{err}");
        // the harness's own input passes
        assert!(agent.input(HARNESS_INPUT, &line).unwrap().line.is_some());
    }
}

#[test]
fn the_last_approval_is_the_newest_opened_and_a_hello_or_typed_yes_changes_it_only_so() {
    let mut agent = Agent::new();
    assert_eq!(agent.last_approval(), None);
    let pacing = json!({"type":"approve","command":"set-pacing: policy maximum","detail":""});
    agent.output(pacing.clone());
    let first = agent.asking().unwrap().id;
    assert_eq!(agent.last_approval(), Some(first.clone()));
    // a typed yes, the harness's own or a watcher's, leaves it as it is:
    // only the hub's `decide` makes a yes
    agent.input(HARNESS_INPUT, &json!({"type":"decision","answer":"y"})).unwrap();
    assert_eq!(agent.last_approval(), Some(first.clone()));
    // a newer approval is the last
    agent.output(pacing);
    let second = agent.asking().unwrap().id;
    assert_ne!(second, first);
    assert_eq!(agent.last_approval(), Some(second));
    // MICA's hello voids it
    agent.output(json!({"type":"hello","protocol":2,"version":"1.109.0","features":[]}));
    assert_eq!(agent.last_approval(), None);
}

/// a `tool-banner` opening a call
fn banner(call: &str) -> Value {
    json!({"type":"tool-banner","name":"Read","args":"docs/x.md","attention":"none",
        "call":call})
}

/// the `tool-result` closing it
fn result(call: &str) -> Value {
    json!({"type":"tool-result","tool":"Read","ok":true,"summary":"1 line","call":call})
}

/// the summary's `tool` field, absent when no call is open
fn tool(agent: &Agent) -> Option<Value> {
    agent.summary().and_then(|summary| summary.get("tool").cloned())
}

/// a MICA in a turn
fn working() -> Agent {
    let mut agent = replaying();
    agent.output(json!({"type":"title","activity":"working"}));
    agent
}

#[test]
fn a_call_is_open_from_its_banner_to_its_result_by_call_id() {
    let mut agent = working();
    assert_eq!(tool(&agent), None);
    agent.output(banner("c1"));
    assert_eq!(tool(&agent), Some(json!(true)));
    // another call's result closes nothing
    agent.output(result("c9"));
    assert_eq!(tool(&agent), Some(json!(true)));
    agent.output(result("c1"));
    assert_eq!(tool(&agent), None);
}

#[test]
fn overlapping_calls_keep_it_open_until_the_last_result() {
    let mut agent = working();
    agent.output(banner("c1"));
    agent.output(banner("c2"));
    agent.output(result("c1"));
    assert_eq!(tool(&agent), Some(json!(true)));
    agent.output(result("c2"));
    assert_eq!(tool(&agent), None);
}

/// a `tool-banner` that names its tool, as MICA sends it
fn named(tool: &str, call: &str) -> Value {
    json!({"type":"tool-banner","tool":tool,"arguments":"","call":call})
}

/// the summary's `open_call`, absent when none is shown
fn open_call(agent: &Agent) -> Option<Value> {
    agent.summary().and_then(|summary| summary.get("open_call").cloned())
}

#[test]
fn the_oldest_open_call_is_named_with_how_many_others_are_open() {
    let mut agent = working();
    assert_eq!(open_call(&agent), None);
    agent.output(named("release-gate", "c17"));
    assert_eq!(open_call(&agent), Some(json!({"tool": "release-gate", "call": "c17"})));
    agent.output(named("run-shell", "c18"));
    agent.output(named("mail-send", "c19"));
    assert_eq!(
        open_call(&agent),
        Some(json!({"tool": "release-gate", "call": "c17", "more": 2}))
    );
    // the oldest ends: the next oldest is named
    agent.output(result("c17"));
    assert_eq!(open_call(&agent), Some(json!({"tool": "run-shell", "call": "c18", "more": 1})));
    agent.output(result("c18"));
    agent.output(result("c19"));
    assert_eq!(open_call(&agent), None);
}

#[test]
fn an_unnamed_oldest_call_is_skipped_and_counts_in_more() {
    let mut agent = working();
    // an older MICA's banner has no `tool`; a name with a capital or a space is not valid
    agent.output(banner("c1"));
    agent.output(named("Run Shell", "c2"));
    assert_eq!(tool(&agent), Some(json!(true)));
    assert_eq!(open_call(&agent), None);
    agent.output(named("run-shell", "c3"));
    assert_eq!(open_call(&agent), Some(json!({"tool": "run-shell", "call": "c3", "more": 2})));
}

#[test]
fn a_call_id_too_long_to_match_is_not_named() {
    let mut agent = working();
    agent.output(named("run-shell", &"c".repeat(SUMMARY_TEXT_MAX + 1)));
    assert_eq!(tool(&agent), Some(json!(true)));
    assert_eq!(open_call(&agent), None);
}

#[test]
fn open_call_goes_with_the_open_calls_on_a_prompt() {
    let mut agent = working();
    agent.output(named("run-shell", "c1"));
    agent.output(prompt());
    assert_eq!(open_call(&agent), None);
}

#[test]
fn the_prompt_clears_every_open_call() {
    let mut agent = working();
    agent.output(banner("c1"));
    agent.output(banner("c2"));
    // the title still says working: only the clearing hides it
    agent.output(prompt());
    assert_eq!(tool(&agent), None);
    // no result comes for them, and a later one closes nothing
    agent.input(A, &line("next")).unwrap();
    agent.output(result("c1"));
    agent.output(banner("c3"));
    agent.output(result("c3"));
    assert_eq!(tool(&agent), None);
}

#[test]
fn a_hello_clears_every_open_call_a_restarts_hello_too() {
    let mut agent = working();
    agent.output(banner("c1"));
    agent.output(hello(&["replay-requests"]));
    assert_eq!(tool(&agent), None);

    let mut agent = working();
    agent.output(prompt());
    agent.input(A, &line("/restart")).unwrap();
    agent.output(banner("c1"));
    agent.output(banner("c2"));
    agent.output(hello(&["replay-requests"]));
    assert!(!agent.restarting());
    assert_eq!(tool(&agent), None);
}

#[test]
fn the_tool_field_shows_only_while_working() {
    let mut agent = working();
    agent.output(banner("c1"));
    // an open approval decides the state first, and hides it
    agent.output(approve());
    assert_eq!(agent.summary().unwrap()["state"], json!("approval"));
    assert_eq!(tool(&agent), None);
    agent
        .input(A, &json!({"type":"decision","answer":"y"}))
        .unwrap();
    assert_eq!(tool(&agent), Some(json!(true)));
    // an open question too
    agent.output(json!({"type":"reply","request":"which?"}));
    assert_eq!(tool(&agent), None);
    agent
        .input(A, &json!({"type":"answer","text":"main"}))
        .unwrap();
    assert_eq!(tool(&agent), Some(json!(true)));
    // and a state other than working
    agent.output(json!({"type":"title","activity":"away"}));
    assert_eq!(tool(&agent), None);
}

#[test]
fn a_replayed_banner_opens_no_call() {
    let mut agent = working();
    agent.output(begin("catch-up", None));
    agent.output(json!({"type":"history","entry":banner("c1")}));
    agent.output(done());
    assert_eq!(tool(&agent), None);
}

#[test]
fn open_calls_stop_at_the_bound_and_the_prompt_clears_them() {
    let mut agent = working();
    for n in 0..=MAX_OPEN_CALLS {
        agent.output(banner(&format!("c{n}")));
    }
    // the one past the bound is not kept; the field shows anyway
    assert_eq!(agent.calls.len(), MAX_OPEN_CALLS);
    assert_eq!(tool(&agent), Some(json!(true)));
    agent.output(prompt());
    assert!(agent.calls.is_empty());
    assert_eq!(tool(&agent), None);
}

// --- 175633: the context estimate reaches every watcher

#[test]
fn a_context_estimate_reaches_every_watcher_unchanged() {
    let mut agent = Agent::new();
    let status = json!({"type":"context-status","percent":12,"tokens":24000,"estimate":true});
    assert_eq!(agent.output(status.clone()), all(status));
    let mut estimated = prompt();
    estimated["percent"] = json!(12);
    estimated["estimate"] = json!(true);
    assert_eq!(agent.output(estimated.clone()), all(estimated));
}
