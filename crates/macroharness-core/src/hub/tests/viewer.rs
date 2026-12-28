//! Viewer sessions: a front end's `start` and an agent's `open-file-viewer` open
//! one through one route; the process's frames are relayed both ways, by
//! tag; one viewer per file; only a `stop` closes one; the open ones are
//! remembered for the next harness.

use super::*;
use macroharness_sessions::viewer::Remembered;

/// a rig whose macrospace keeps state (it has a `.macrospace/`), with two
/// files in `ms/docs`
fn viewer_rig() -> Rig {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.root.path().join(".macrospace")).unwrap();
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    std::fs::write(rig.root.path().join("ms/docs/b.svg"), "<svg/>\n").unwrap();
    rig
}

impl Rig {
    /// `client` opens a viewer of `path` in `ms`; returns its id and fake process
    pub(super) fn view(&self, client: &Watcher, path: &str) -> (String, Fake) {
        client.send(
            json!({"type":"start","req":"v","kind":"viewer","location":"ms","payload":{"path":path}}),
        );
        let Outbound::Started { session, .. } = client.next() else {
            panic!("not started")
        };
        assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
        let fake = self.spawner.spawned.lock().unwrap().last().unwrap().clone();
        (session, fake)
    }

    fn remembered(&self) -> Vec<String> {
        Remembered::read(self.root.path()).unwrap().viewers
    }
}

impl Watcher {
    /// the sessions of `kind`, as `list` gives them
    pub(super) fn listed(&self, kind: &str) -> Vec<SessionInfo> {
        self.send(json!({"type":"list"}));
        match self.next() {
            Outbound::Sessions { sessions, .. } => sessions
                .into_iter()
                .filter(|info| info.kind == kind)
                .collect(),
            other => panic!("not sessions: {other:?}"),
        }
    }

    pub(super) fn input(&self, session: &str, payload: Value) {
        self.send(json!({"type":"input","session":session,"payload":payload}));
    }
}

/// what the fake process was sent, as JSON
pub(super) fn sent_up(fake: &Fake) -> Vec<Value> {
    fake.received_all()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_viewer_starts_relays_both_ways_and_stops() {
    let rig = viewer_rig();
    let client = rig.client();
    client.send(json!({"type":"start","req":"v","kind":"viewer","location":"ms","payload":{"path":"docs/a.md"}}));
    let Outbound::Started {
        req,
        session,
        kind,
        location,
        ..
    } = client.next()
    else {
        panic!("not started")
    };
    assert_eq!(req.as_deref(), Some("v"));
    assert_eq!(kind, "viewer");
    assert_eq!(location, "ms/docs", "the file's folder");
    assert_eq!(
        client.next(),
        Outbound::SessionStarted {
            session: session.clone(),
            kind: "viewer".into(),
            location: "ms/docs".into(),
            summary: Some(Box::new(
                json!({"path":"docs/a.md","microspace":"ms"})
            )),
        }
    );

    // the toolbox's open-file-viewer process, at the microspace's root
    let fake = rig.fake(0);
    let ms = rig.root.path().canonicalize().unwrap().join("ms");
    assert_eq!(fake.launch.program, "fake-toolbox");
    assert_eq!(
        fake.launch.args,
        [
            "--open-file-viewer",
            "docs/a.md",
            "--microspace",
            &ms.display().to_string()
        ]
    );
    assert_eq!(fake.launch.dir, ms);
    assert!(fake.received_all().is_empty(), "the harness line is MICA's");

    // down: as they are, and the state is in the summary
    let state = json!({"type":"viewer-state","state":"ok"});
    let content = json!({"type":"viewer-content","seq":1,"path":"docs/a.md","media_type":"text/markdown","size":4,"sha256":"00","modified":"2026-11-10T21:14:02+11:00","chunk":0,"chunks":1,"data":"IyBBCg=="});
    fake.says(state.clone());
    assert_eq!(
        client.line(),
        Outbound::Event {
            session: session.clone(),
            payload: state
        }
    );
    assert_eq!(
        client.line(),
        Outbound::SessionUpdated {
            session: session.clone(),
            summary: json!({"path":"docs/a.md","microspace":"ms","state":"ok"}),
        }
    );
    fake.says(content.clone());
    assert_eq!(client.event(), content);

    // up: with the harness's tag, whose answer comes back without it
    client.input(
        &session,
        json!({"type":"viewer-resource-request","id":"r1","path":"images/x.svg"}),
    );
    wait_for("the request", || !fake.received_all().is_empty());
    let tag = client.0.id().to_string();
    assert_eq!(
        sent_up(&fake),
        [json!({"type":"viewer-resource-request","id":"r1","path":"images/x.svg","tag":tag})]
    );
    fake.says(json!({"type":"viewer-resource-failed","id":"r1","reason":"missing","tag":tag}));
    assert_eq!(
        client.event(),
        json!({"type":"viewer-resource-failed","id":"r1","reason":"missing"})
    );

    // nothing else goes up
    for refused in [
        json!({"type":"viewer-close"}),
        json!({"type":"viewer-unknown"}),
        json!({}),
    ] {
        client.input(&session, refused);
        assert!(client.error().contains("only `stop` closes it"));
    }
    client.input(&session, json!({"type":"viewer-refresh","tag":7}));
    assert_eq!(client.error(), "a viewer frame's `tag` is a string");
    assert_eq!(sent_up(&fake).len(), 1);

    // a front end's stop closes it, and it is forgotten
    assert_eq!(rig.remembered(), ["ms/docs/a.md"]);
    client.send(json!({"type":"stop","session":session}));
    assert_eq!(
        client.next(),
        Outbound::Stopped {
            req: None,
            session: session.clone()
        }
    );
    assert_eq!(client.next(), ending(&session, EndReason::Stopped));
    assert!(fake.closed());
    assert!(rig.remembered().is_empty());
}

#[test]
fn a_file_has_one_viewer_and_a_second_open_answers_with_it() {
    let rig = viewer_rig();
    let a = rig.client();
    let (session, _) = rig.view(&a, "docs/a.md");
    let b = rig.client();

    // another client, by another spelling of the file: it joins
    b.send(json!({"type":"start","req":"again","kind":"viewer","location":"ms/docs","payload":{"path":"./x/../a.md"}}));
    let joined = |req: &str| Outbound::Attached {
        req: Some(req.into()),
        session: session.clone(),
        kind: "viewer".into(),
        location: "ms/docs".into(),
    };
    assert_eq!(b.next(), joined("again"));
    // a client watching it already is told which it is, not refused
    for client in [&a, &b] {
        client.send(json!({"type":"start","req":"mine","kind":"viewer","location":"ms","payload":{"path":"docs/a.md"}}));
        assert_eq!(client.next(), joined("mine"));
    }
    assert_eq!(rig.spawned(), 1);
    assert_eq!(a.listed("viewer")[0].watchers, 2);

    // another file is another viewer
    let (other, _) = rig.view(&a, "docs/b.svg");
    assert_ne!(other, session);
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));
    assert_eq!(rig.spawned(), 2);
    assert_eq!(rig.remembered(), ["ms/docs/a.md", "ms/docs/b.svg"]);
}

#[test]
fn a_file_outside_every_microspace_and_a_bad_path_are_refused() {
    let rig = viewer_rig();
    let client = rig.client();
    let start = |location: &str, payload: Value| {
        client.send(json!({"type":"start","kind":"viewer","location":location,"payload":payload}));
        client.error()
    };
    // the rig's `file` is in the macrospace, in no microspace
    let outside = start(".", json!({"path":"file"}));
    assert!(
        outside.ends_with("/file is outside every microspace"),
        "{outside}"
    );
    for (payload, why) in [
        (
            json!({"path":"../file"}),
            "is not a file within the location",
        ),
        (
            json!({"path":"/etc/hosts"}),
            "is not a file within the location",
        ),
        (json!({"path":""}), "is not a file within the location"),
        (json!({"path":"docs"}), "is a folder, not a file"),
        (json!({"path":"nowhere/a.md"}), "its folder"),
        (json!({}), "bad viewer start payload"),
        (
            json!({"path":"docs/a.md","mode":"write"}),
            "bad viewer start payload",
        ),
        (Value::Null, "bad viewer start payload"),
    ] {
        let error = start("ms", payload.clone());
        assert!(error.contains(why), "{payload}: {error}");
    }
    assert_eq!(rig.spawned(), 0);

    // a file that isn't there (yet) opens: the process says `missing`
    let (_, fake) = rig.view(&client, "docs/later.md");
    assert_eq!(fake.launch.args[1], "docs/later.md");

    // a process that won't run is the start's error
    rig.spawner.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        start("ms", json!({"path":"docs/a.md"})),
        "can't run fake-toolbox: no such file"
    );
    assert_eq!(rig.remembered(), ["ms/docs/later.md"]);
}

#[test]
fn a_viewer_asked_for_in_a_window_of_its_own_is_shown_to_every_client() {
    let rig = viewer_rig();
    let client = rig.client();
    let (_, mica) = rig.start(&client);
    // a client that watches nothing hears it too: it goes to every client
    let other = rig.client();

    // `window`: the new viewer's `session-started`, then `show-window` with it
    let open = json!({"type":"open-file-viewer","path":"docs/a.md","window":true});
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    let Outbound::SessionStarted {
        session: viewer,
        kind,
        ..
    } = client.next()
    else {
        panic!("no viewer")
    };
    assert_eq!(kind, "viewer");
    let shown = Outbound::ShowWindow {
        session: viewer.clone(),
    };
    assert_eq!(client.next(), shown);
    assert!(matches!(other.next(), Outbound::SessionStarted { .. }));
    assert_eq!(other.next(), shown);
    assert_eq!(rig.spawned(), 2);

    // the file open already: `show-window` with the viewer running, and no
    // second viewer
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    assert_eq!(client.next(), shown);
    assert_eq!(other.next(), shown);
    client.quiet();
    other.quiet();
    assert_eq!(rig.spawned(), 2);

    // `window` false or missing: no `show-window`, for a new viewer or one
    // open
    for open in [
        json!({"type":"open-file-viewer","path":"docs/a.md","window":false}),
        json!({"type":"open-file-viewer","path":"docs/a.md"}),
    ] {
        mica.says(open.clone());
        assert_eq!(client.event(), open);
        client.quiet();
    }
    let open = json!({"type":"open-file-viewer","path":"docs/b.md","window":false});
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    client.quiet();
    assert!(matches!(other.next(), Outbound::SessionStarted { .. }));
    other.quiet();
    assert_eq!(rig.spawned(), 3);

    // one it can't open: the diagnostic, and no `show-window`
    let bad = json!({"type":"open-file-viewer","path":"../file","window":true});
    mica.says(bad.clone());
    assert_eq!(client.event(), bad);
    assert!(matches!(client.next(), Outbound::Diagnostic { .. }));
    client.quiet();
    other.quiet();

    // `window` is a viewer's alone: an editor opens with no `show-window`
    let edit = json!({"type":"open-file-editor","path":"docs/a.md","window":true});
    mica.says(edit.clone());
    assert_eq!(client.event(), edit);
    let Outbound::SessionStarted { kind, .. } = client.next() else {
        panic!("no editor")
    };
    assert_eq!(kind, "editor");
    client.quiet();
    assert!(matches!(other.next(), Outbound::SessionStarted { .. }));
    other.quiet();
    assert_eq!(rig.spawned(), 4);
}

#[test]
fn an_agent_opens_a_viewer_and_nothing_but_a_stop_closes_it() {
    let rig = viewer_rig();
    let client = rig.client();
    let (agent, mica) = rig.start(&client);
    // MICA is told first that a harness reads its events
    assert_eq!(
        sent_up(&mica)[0],
        json!({"type":"harness","features":["viewer","editor","conversation-deleted","viewer-window","restart-requested","switch-requested","place","start-agent","emergency","agent-command","agent-stop","red-alert","line-microspaces","line-make-microspace","line-pause","line-unpause","line-nominate","line-relink","line-repair","line-mover-deliver","line-mover-restart","line-resume-go","line-restart-agent","line-archive-conversation","reminders","reminder-calls","pacing"],"version":env!("CARGO_PKG_VERSION")})
    );

    // its `open-file-viewer` is relayed as any event, and starts a viewer no one watches
    let open = json!({"type":"open-file-viewer","path":"docs/a.md"});
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    let Outbound::SessionStarted {
        session: viewer,
        kind,
        location,
        ..
    } = client.next()
    else {
        panic!("no viewer")
    };
    assert_eq!((kind.as_str(), location.as_str()), ("viewer", "ms/docs"));
    assert_eq!(rig.fake(1).launch.args[1], "docs/a.md");
    assert_eq!(client.listed("viewer")[0].watchers, 0);
    assert_eq!(rig.remembered(), ["ms/docs/a.md"]);

    // the file open already: nothing new
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    client.quiet();
    assert_eq!(rig.spawned(), 2);

    // one it can't open: the agent's watchers are told why
    let bad = json!({"type":"open-file-viewer","path":"../file"});
    mica.says(bad.clone());
    assert_eq!(client.event(), bad);
    let Outbound::Diagnostic { session, text } = client.next() else {
        panic!("no diagnostic")
    };
    assert_eq!(session, agent);
    assert!(
        text.starts_with("can't open a viewer for \"../file\":"),
        "{text}"
    );

    // the old name opens nothing (no alias is kept)
    let old = json!({"type":"open-file","path":"docs/b.svg"});
    mica.says(old.clone());
    assert_eq!(client.event(), old);
    client.quiet();
    assert_eq!(rig.spawned(), 2);

    // nothing MICA says closes it: a `stop` is a request an agent may not
    // make (item 022606), refused; anything else is relayed
    mica.says(json!({"type":"stop","req":"v1","session":viewer}));
    let refused = super::starting::answer(&mica, "v1");
    assert_eq!((refused["line"].as_str(), refused["ok"].as_bool()), (Some("stop"), Some(false)));
    let line = json!({"type":"close-file","path":"docs/a.md"});
    mica.says(line.clone());
    assert_eq!(client.event(), line);
    // nor the agent's session ending
    client.send(json!({"type":"stop","session":agent}));
    assert!(matches!(client.next(), Outbound::Stopped { .. }));
    assert_eq!(client.next(), ending(&agent, EndReason::Stopped));
    // nor its last watcher leaving, by a detach or by going
    client.attach(&viewer);
    client.send(json!({"type":"detach","session":viewer}));
    assert!(matches!(client.next(), Outbound::Detached { .. }));
    let passing = rig.client();
    passing.attach(&viewer);
    passing.0.input.close();
    wait_for("the watcher to go", || {
        client.listed("viewer")[0].watchers == 0
    });
    assert!(!rig.fake(1).closed());
    assert_eq!(rig.remembered(), ["ms/docs/a.md"]);

    // a front end's stop does, from one that isn't watching it too
    client.send(json!({"type":"stop","session":viewer}));
    loop {
        if client.next() == ending(&viewer, EndReason::Stopped) {
            break;
        }
    }
    assert!(rig.fake(1).closed());
    assert!(rig.remembered().is_empty());
}

#[test]
fn a_late_joiner_asks_and_the_answer_is_its_alone() {
    let rig = viewer_rig();
    let a = rig.client();
    let (session, fake) = rig.view(&a, "docs/a.md");
    fake.says(json!({"type":"viewer-state","state":"ok"}));
    assert!(matches!(a.next(), Outbound::Event { .. }));

    // attaching gives nothing: the harness keeps no copy
    let b = rig.client();
    b.attach(&session);
    b.quiet();
    assert!(fake.received_all().is_empty());

    // each asks, one with a tag of its own
    b.input(&session, json!({"type":"viewer-refresh"}));
    a.input(&session, json!({"type":"viewer-refresh","tag":"c2"}));
    wait_for("the refreshes", || fake.received_all().len() == 2);
    let (a_id, b_id) = (a.0.id(), b.0.id());
    assert_eq!(
        sent_up(&fake),
        [
            json!({"type":"viewer-refresh","tag":b_id.to_string()}),
            json!({"type":"viewer-refresh","tag":format!("{a_id}/c2")}),
        ]
    );

    // the answers go to the one that asked, its own tag back
    fake.says(json!({"type":"viewer-state","state":"ok","tag":b_id.to_string()}));
    fake.says(json!({"type":"viewer-state","state":"ok","tag":format!("{a_id}/c2")}));
    assert_eq!(b.event(), json!({"type":"viewer-state","state":"ok"}));
    assert_eq!(
        a.event(),
        json!({"type":"viewer-state","state":"ok","tag":"c2"})
    );
    a.quiet();
    b.quiet();

    // a frame with no tag, or a tag that isn't the harness's, is everyone's
    for everyone in [
        json!({"type":"viewer-state","state":"missing","detail":{"message":"File removed"}}),
        json!({"type":"viewer-state","state":"ok","tag":"not-ours"}),
    ] {
        fake.says(everyone.clone());
        assert_eq!(a.event(), everyone);
        assert_eq!(b.event(), everyone);
    }

    // an answer for a watcher that has gone goes nowhere
    b.0.input.close();
    wait_for("b to go", || a.listed("viewer")[0].watchers == 1);
    fake.says(json!({"type":"viewer-state","state":"ok","tag":b_id.to_string()}));
    a.quiet();
}

#[test]
fn the_open_viewers_are_reopened_by_the_next_harness() {
    let rig = viewer_rig();
    let client = rig.client();
    rig.view(&client, "docs/a.md");
    let (closed, _) = rig.view(&client, "docs/b.svg");
    client.send(json!({"type":"stop","session":closed}));
    assert!(matches!(client.next(), Outbound::Stopped { .. }));
    assert_eq!(client.next(), ending(&closed, EndReason::Stopped));
    assert_eq!(rig.remembered(), ["ms/docs/a.md"]);

    // the harness stopping closes its viewers, and keeps them in mind
    let fake = rig.fake(0);
    let root = rig.shutdown_keeping_root();
    assert!(fake.closed());
    let state = Remembered::file(root.path());
    assert_eq!(
        Remembered::read(root.path()).unwrap().viewers,
        ["ms/docs/a.md"]
    );

    // one whose microspace has gone since is forgotten
    std::fs::write(
        &state,
        r#"{"viewers":["ms/docs/a.md","gone/x.md","ms/docs/a.md"]}"#,
    )
    .unwrap();
    let rig = Rig::over(root, |_| {});
    let client = rig.client();
    let open = client.listed("viewer");
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].location, "ms/docs");
    assert_eq!(open[0].watchers, 0);
    assert_eq!(
        open[0].summary,
        Some(json!({"path":"docs/a.md","microspace":"ms"}))
    );
    assert_eq!(rig.fake(0).launch.args[1], "docs/a.md");
    assert_eq!(rig.spawned(), 1);
    assert_eq!(rig.remembered(), ["ms/docs/a.md"]);

    // a viewer whose process exits by itself is forgotten
    rig.fake(0).events.exited(Some(1));
    assert_eq!(
        client.next(),
        ended(&open[0].session, EndReason::Exited, Some(1))
    );
    assert!(rig.remembered().is_empty());
}

#[test]
fn a_macrospace_with_no_state_folder_remembers_nothing() {
    let rig = Rig::new();
    let client = rig.client();
    rig.view(&client, "docs/a.md");
    client.quiet();
    assert!(!rig.root.path().join(".macrospace").exists());
}

#[test]
fn a_viewers_info_stderr_line_reaches_no_watcher_but_a_warning_does() {
    // 070947: the viewer runs at the harness's level, so its info lines are log
    // lines, not diagnostics for the watchers
    let rig = viewer_rig();
    let client = rig.client();
    let (session, fake) = rig.view(&client, "docs/a.md");
    let info = "2026-12-13T15:00:00.000+08:00 info pid 7 viewer: watcher started";
    let warning = "2026-12-13T15:00:00.000+08:00 warning pid 7 viewer: slow look";
    fake.events.stderr(info);
    fake.events.stderr(warning);
    assert_eq!(
        client.next(),
        Outbound::Diagnostic {
            session,
            text: warning.into()
        },
        "the info line came first and reached nobody"
    );
    client.quiet();
}
