use serde_json::json;

use super::*;

const A: ClientId = 1;
const B: ClientId = 2;
const C: ClientId = 3;

fn editor() -> Editor {
    Editor::new("docs/a.md", "ms")
}

fn role_of(watcher: ClientId, role: &str) -> Delivery {
    Delivery {
        to: Route::Only(watcher),
        payload: json!({"type":"editor-role","role":role}),
    }
}

/// what an input sends the process (`None`: nothing)
fn up(editor: &mut Editor, from: ClientId, payload: Value) -> Option<Value> {
    let forward = editor.input(from, &payload).unwrap();
    forward
        .line
        .map(|line| serde_json::from_str(&line).unwrap())
}

fn edit() -> Value {
    json!({"type":"editor-edit","base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}]})
}

#[test]
fn the_launch_is_the_toolboxs_editor_at_the_microspaces_root() {
    let launch = launch(Path::new("/m/ms"), "docs/a.md", "fx-microtoolbox", "info");
    assert_eq!(launch.program, "fx-microtoolbox");
    assert_eq!(
        launch.args,
        ["--open-file-editor", "docs/a.md", "--microspace", "/m/ms"]
    );
    assert_eq!(launch.dir, Path::new("/m/ms"));
}

#[test]
fn the_starter_writes_and_a_later_watcher_reads() {
    let mut editor = editor();
    assert_eq!(editor.started(A), [role_of(A, "writer")]);
    let catchup = editor.attached(B);
    assert_eq!(
        catchup.to_watcher,
        [json!({"type":"editor-role","role":"reader"})]
    );
    assert!(
        catchup.to_instance.is_empty(),
        "the watcher asks for the text"
    );

    // a reader's edits, saves and resolves are dropped; its refresh goes up
    for dropped in [
        edit(),
        json!({"type":"editor-save"}),
        json!({"type":"editor-resolve","sha256":"ab","data":"x"}),
    ] {
        assert_eq!(up(&mut editor, B, dropped), None);
    }
    assert_eq!(
        up(&mut editor, B, json!({"type":"editor-refresh","tag":"c1"})),
        Some(json!({"type":"editor-refresh","tag":"2/c1"}))
    );

    // the writer's edit goes up tagged, and a refusal comes back to it alone
    assert_eq!(
        up(&mut editor, A, edit()),
        Some(
            json!({"type":"editor-edit","base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}],"tag":"1"})
        )
    );
    let refused =
        json!({"type":"editor-edit-refused","reason":"stale","base_rev":1,"rev":2,"tag":"1"});
    assert_eq!(
        editor.output(refused).deliveries,
        [Delivery {
            to: Route::Only(A),
            payload: json!({"type":"editor-edit-refused","reason":"stale","base_rev":1,"rev":2}),
        }]
    );
    // the changes are everyone's
    let changes =
        json!({"type":"editor-changes","rev":2,"base_rev":1,"changes":[],"origin":"writer"});
    assert_eq!(
        editor.output(changes.clone()).deliveries,
        [Delivery {
            to: Route::All,
            payload: changes
        }]
    );
}

#[test]
fn a_writers_save_is_answered_to_everyone_its_tag_to_it_alone() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    assert_eq!(
        up(&mut editor, A, json!({"type":"editor-save","tag":"s1"})),
        Some(json!({"type":"editor-save","tag":"save-1"}))
    );
    let saved = json!({"type":"editor-saved","rev":3,"sha256":"ab","modified":"m"});
    let mut answer = saved.clone();
    answer["tag"] = "save-1".into();
    assert_eq!(
        editor.output(answer.clone()).deliveries,
        [
            Delivery {
                to: Route::Only(A),
                payload: json!({"type":"editor-saved","rev":3,"sha256":"ab","modified":"m","tag":"s1"}),
            },
            Delivery {
                to: Route::AllBut(vec![A]),
                payload: saved,
            },
        ]
    );
    // answered once: the same tag again is no longer a save's
    assert_eq!(editor.output(answer).deliveries[0].to, Route::All);

    // with no tag of its own, one answer for all; a failure answers too
    assert_eq!(
        up(&mut editor, A, json!({"type":"editor-save"})),
        Some(json!({"type":"editor-save","tag":"save-2"}))
    );
    let failed = json!({"type":"editor-state","state":"save-failed","detail":{"message":"disk full"},"rev":4,"saved_rev":3,"tag":"save-2"});
    let told = editor.output(failed).deliveries;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].to, Route::All);
    assert_eq!(told[0].payload.get("tag"), None);
}

#[test]
fn taking_over_saves_the_old_writers_edits_first() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    editor.attached(C);

    // B takes over: a save of the harness's own goes up, and nothing moves yet
    assert_eq!(
        up(
            &mut editor,
            B,
            json!({"type":"editor-take-over","tag":"t1"})
        ),
        Some(json!({"type":"editor-save","if_present":true,"tag":"save-1"}))
    );
    // meanwhile the old writer's edits are dropped, and C taking over too
    // wins it with no second save
    assert_eq!(up(&mut editor, A, edit()), None);
    assert_eq!(up(&mut editor, C, json!({"type":"editor-take-over"})), None);
    // the save's answer moves the role, and both are told
    let saved = json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m","tag":"save-1"});
    assert_eq!(
        editor.output(saved).deliveries,
        [
            Delivery {
                to: Route::All,
                payload: json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m"}),
            },
            role_of(A, "reader"),
            role_of(C, "writer"),
        ]
    );
    assert!(up(&mut editor, C, edit()).is_some());
    assert_eq!(up(&mut editor, A, edit()), None);

    // the writer asking is told it writes, and calls off a hand-over
    assert_eq!(
        editor
            .input(C, &json!({"type":"editor-take-over"}))
            .unwrap()
            .deliveries,
        [role_of(C, "writer")]
    );
    assert!(up(&mut editor, A, json!({"type":"editor-take-over"})).is_some());
    editor
        .input(C, &json!({"type":"editor-take-over"}))
        .unwrap();
    let saved = json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m","tag":"save-2"});
    assert_eq!(editor.output(saved).deliveries.len(), 1, "no hand-over");
    assert!(up(&mut editor, C, edit()).is_some());
}

#[test]
fn a_merge_waiting_answers_the_hand_overs_save_and_the_role_moves() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    assert!(up(&mut editor, B, json!({"type":"editor-take-over"})).is_some());
    // nothing is saved while a merge waits: the process says so
    let merging =
        json!({"type":"editor-state","state":"merging","rev":5,"saved_rev":4,"tag":"save-1"});
    assert_eq!(
        editor.output(merging).deliveries,
        [
            Delivery {
                to: Route::All,
                payload: json!({"type":"editor-state","state":"merging","rev":5,"saved_rev":4}),
            },
            role_of(A, "reader"),
            role_of(B, "writer"),
        ]
    );
}

#[test]
fn one_taking_over_that_leaves_takes_nothing() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    assert!(up(&mut editor, B, json!({"type":"editor-take-over"})).is_some());
    assert!(editor.detached(B).is_empty());
    let saved = json!({"type":"editor-saved","rev":1,"sha256":"ab","modified":"m","tag":"save-1"});
    assert_eq!(editor.output(saved).deliveries.len(), 1);
    assert!(up(&mut editor, A, edit()).is_some(), "A still writes");
}

#[test]
fn the_writer_leaving_hands_over_to_the_next_after_a_save() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(C);
    editor.attached(B);

    // the first left in line takes over, once the edits are saved
    assert_eq!(
        editor.detached(A),
        [json!({"type":"editor-save","if_present":true,"tag":"save-1"}).to_string()]
    );
    assert_eq!(up(&mut editor, B, edit()), None);
    let saved = json!({"type":"editor-saved","rev":1,"sha256":"ab","modified":"m","tag":"save-1"});
    assert_eq!(
        &editor.output(saved).deliveries[1..],
        [role_of(B, "writer")]
    );

    // a reader leaving changes nothing
    assert!(editor.detached(C).is_empty());

    // the last leaving: its edits are saved, and the next to attach writes
    assert_eq!(
        editor.detached(B),
        [json!({"type":"editor-save","if_present":true}).to_string()]
    );
    assert_eq!(
        editor.attached(C).to_watcher,
        [json!({"type":"editor-role","role":"writer"})]
    );
    assert!(up(&mut editor, C, edit()).is_some());
}

#[test]
fn the_writer_leaving_mid_hand_over_leaves_it_to_go_on() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    editor.attached(C);
    assert!(up(&mut editor, C, json!({"type":"editor-take-over"})).is_some());
    assert!(
        editor.detached(A).is_empty(),
        "the hand-over's save is on its way"
    );
    let saved = json!({"type":"editor-saved","rev":1,"sha256":"ab","modified":"m","tag":"save-1"});
    assert_eq!(
        &editor.output(saved).deliveries[1..],
        [role_of(C, "writer")]
    );
}

#[test]
fn with_nobody_writing_a_take_over_is_at_once() {
    // the writer gone mid-hand-over, and the one taking over gone too
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    editor.attached(C);
    assert!(up(&mut editor, B, json!({"type":"editor-take-over"})).is_some());
    editor.detached(A);
    editor.detached(B);
    assert_eq!(
        editor
            .input(C, &json!({"type":"editor-take-over"}))
            .unwrap(),
        forward(None, vec![role_of(C, "writer")])
    );
    assert!(up(&mut editor, C, edit()).is_some());
}

#[test]
fn only_editor_frames_go_up_and_stop_alone_closes_it() {
    let mut editor = editor();
    editor.started(A);
    for refused in [
        json!({"type":"editor-close"}),
        json!({"type":"line","text":"hi"}),
        json!({"type":"editor-refresh","tag":7}),
        json!({}),
    ] {
        let error = editor.input(A, &refused).unwrap_err();
        assert!(error.contains("only `stop` closes it"), "{error}");
    }
    assert_eq!(
        editor.closing(),
        [json!({"type":"editor-save","if_present":true}).to_string()]
    );
}

#[test]
fn a_front_ends_save_passes_as_it_sent_it() {
    let mut editor = editor();
    editor.started(A);
    // Save Again: no `if_present`, so the process writes a removed file back
    assert_eq!(
        up(&mut editor, A, json!({"type":"editor-save","tag":"s1"})),
        Some(json!({"type":"editor-save","tag":"save-1"}))
    );
    assert_eq!(
        up(
            &mut editor,
            A,
            json!({"type":"editor-save","if_present":false,"tag":"s2"})
        ),
        Some(json!({"type":"editor-save","tag":"save-2"}))
    );
    // one that asks for `if_present` keeps it
    assert_eq!(
        up(
            &mut editor,
            A,
            json!({"type":"editor-save","if_present":true})
        ),
        Some(json!({"type":"editor-save","if_present":true,"tag":"save-3"}))
    );
}

#[test]
fn a_missing_answer_to_an_own_save_is_no_failure() {
    let missing = |tag: Option<&str>| {
        let mut state = json!({"type":"editor-state","state":"missing","rev":3,"saved_rev":2});
        if let Some(tag) = tag {
            state["tag"] = tag.into();
        }
        state
    };
    let told = missing(None);

    // a hand-over's save: the role moves all the same
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);
    assert!(up(&mut editor, B, json!({"type":"editor-take-over"})).is_some());
    assert_eq!(
        editor.output(missing(Some("save-1"))).deliveries,
        [
            Delivery {
                to: Route::All,
                payload: told.clone(),
            },
            role_of(A, "reader"),
            role_of(B, "writer"),
        ]
    );

    // the last writer leaving, and a stop: nothing waits on the answer, which
    // is everyone's
    assert!(editor.detached(A).is_empty());
    assert_eq!(editor.detached(B).len(), 1);
    assert_eq!(
        editor.output(told.clone()).deliveries,
        [Delivery {
            to: Route::All,
            payload: told.clone(),
        }]
    );
    assert_eq!(editor.closing().len(), 1);

    // a writer's own save is answered the same way, its tag to it alone
    assert_eq!(editor.attached(A).to_watcher.len(), 1);
    assert!(up(&mut editor, A, json!({"type":"editor-save","tag":"s1"})).is_some());
    let answer = editor.output(missing(Some("save-2"))).deliveries;
    assert_eq!(answer[0].to, Route::Only(A));
    assert_eq!(answer[0].payload["tag"], "s1");
    assert_eq!(answer[0].payload["state"], "missing");
}

#[test]
fn the_summary_has_the_state_and_waiting_edits() {
    let mut editor = editor();
    assert_eq!(
        editor.summary(),
        Some(json!({"path":"docs/a.md","microspace":"ms"}))
    );
    editor.output(json!({"type":"editor-state","state":"ok","rev":1,"saved_rev":1}));
    assert_eq!(
        editor.summary(),
        Some(json!({"path":"docs/a.md","microspace":"ms","state":"ok"}))
    );
    editor.output(
        json!({"type":"editor-changes","rev":2,"base_rev":1,"changes":[],"origin":"writer"}),
    );
    assert_eq!(editor.summary().unwrap()["unsaved"], true);
    editor.output(json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m"}));
    assert_eq!(editor.summary().unwrap().get("unsaved"), None);
    editor.output(json!({"type":"editor-content","rev":3,"path":"docs/a.md"}));
    assert_eq!(editor.summary().unwrap()["unsaved"], true);
    editor.output(json!({"type":"editor-state","state":"merging","rev":3,"saved_rev":3}));
    assert_eq!(
        editor.summary(),
        Some(json!({"path":"docs/a.md","microspace":"ms","state":"merging"}))
    );
}

#[test]
fn the_conversation_edits_beside_the_writer_and_a_claimed_origin_is_dropped() {
    let mut editor = editor();
    editor.started(A);
    editor.attached(B);

    // a front end's claim of the conversation's origin: dropped, and a
    // reader's edit dropped with it
    let mut claimed = edit();
    claimed["origin"] = "conversation".into();
    assert_eq!(up(&mut editor, B, claimed.clone()), None);
    assert_eq!(
        up(&mut editor, A, claimed),
        Some(
            json!({"type":"editor-edit","base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}],"tag":"1"})
        )
    );

    // the conversation's edits and selections go up marked, writer or not
    assert_eq!(
        up(&mut editor, CONVERSATION, edit()),
        Some(
            json!({"type":"editor-edit","base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}],"origin":"conversation","tag":"0"})
        )
    );
    assert_eq!(
        up(&mut editor, CONVERSATION, json!({"type":"editor-refresh"})),
        Some(json!({"type":"editor-refresh","tag":"0"}))
    );
    // but it never saves, resolves or takes over: the writer does
    for refused in [
        json!({"type":"editor-save"}),
        json!({"type":"editor-resolve","sha256":"ab","data":"x"}),
        json!({"type":"editor-take-over"}),
    ] {
        let message = editor.input(CONVERSATION, &refused).unwrap_err();
        assert!(message.contains("editor-selection"), "{message}");
    }
}

#[test]
fn a_moved_file_starts_its_state_afresh() {
    let mut editor = editor();
    editor.started(A);
    editor.output(json!({"type":"editor-state","state":"ok","rev":3}));
    editor.moved("docs/b.md");
    let summary = editor.summary().unwrap();
    assert_eq!(summary["path"], "docs/b.md");
    assert_eq!(summary.get("state"), None, "{summary}");
}

#[test]
fn a_retargeted_file_keeps_its_state_and_the_retarget_is_the_harnesss_alone() {
    let mut editor = editor();
    editor.started(A);
    editor.output(json!({"type":"editor-state","state":"ok","rev":3,"saved_rev":2}));
    let line = editor.retarget("docs/b.md").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"type":"editor-retarget","path":"docs/b.md"})
    );
    let summary = editor.summary().unwrap();
    assert_eq!(summary["path"], "docs/b.md");
    assert_eq!(summary["state"], "ok", "{summary}");
    assert_eq!(summary["unsaved"], true, "{summary}");
    let retarget = json!({"type":"editor-retarget","path":"x.md"});
    for from in [A, CONVERSATION] {
        let refused = editor.input(from, &retarget).unwrap_err();
        assert!(refused.contains("harness's own"), "{refused}");
    }
}
