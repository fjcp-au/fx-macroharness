//! Editor sessions through the hub: a front end's `start` and an agent's
//! `open-file-editor` open one through the viewer's route; the frames are
//! relayed both ways; one editor per file; the writer's role, and taking
//! over; a save before a stop; only a front end's `stop` closes one; the
//! open ones are reopened by the next harness; each agent is told which
//! files of its microspace are open.

use super::viewer::sent_up;
use super::*;
use macroharness_sessions::viewer::Remembered;

/// a rig whose macrospace keeps state, with a file in `ms/docs`
fn editor_rig() -> Rig {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.root.path().join(".macrospace")).unwrap();
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    rig
}

fn role(role: &str) -> Value {
    json!({"type":"editor-role","role":role})
}

fn edit() -> Value {
    json!({"type":"editor-edit","base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}]})
}

fn start(path: &str) -> Value {
    json!({"type":"start","req":"e","kind":"editor","location":"ms","payload":{"path":path}})
}

impl Rig {
    /// `client` opens an editor on `path` in `ms`, and is told it writes;
    /// returns its id and fake process
    pub(super) fn edit(&self, client: &Watcher, path: &str) -> (String, Fake) {
        client.send(start(path));
        let Outbound::Started { session, .. } = client.next() else {
            panic!("not started")
        };
        assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
        assert_eq!(client.event(), role("writer"));
        let fake = self.spawner.spawned.lock().unwrap().last().unwrap().clone();
        (session, fake)
    }

    fn remembered_editors(&self) -> Vec<String> {
        Remembered::read(self.root.path()).unwrap().editors
    }
}

/// the `editors` lines MICA was sent
fn editors_lines(mica: &Fake) -> Vec<Value> {
    sent_up(mica)
        .into_iter()
        .filter(|line| line["type"] == "editors")
        .collect()
}

#[test]
fn an_editor_starts_relays_and_saves_before_it_stops() {
    let rig = editor_rig();
    let client = rig.client();
    client.send(start("docs/a.md"));
    let Outbound::Started {
        session,
        kind,
        location,
        ..
    } = client.next()
    else {
        panic!("not started")
    };
    assert_eq!((kind.as_str(), location.as_str()), ("editor", "ms/docs"));
    assert_eq!(
        client.next(),
        Outbound::SessionStarted {
            session: session.clone(),
            kind: "editor".into(),
            location: "ms/docs".into(),
            summary: Some(Box::new(
                json!({"path":"docs/a.md","microspace":"ms"})
            )),
        }
    );
    // the starter writes
    assert_eq!(client.event(), role("writer"));

    // the toolbox's open-file-editor process, at the microspace's root
    let fake = rig.fake(0);
    let ms = rig.root.path().canonicalize().unwrap().join("ms");
    assert_eq!(fake.launch.program, "fake-toolbox");
    assert_eq!(
        fake.launch.args,
        [
            "--open-file-editor",
            "docs/a.md",
            "--microspace",
            &ms.display().to_string()
        ]
    );
    assert_eq!(fake.launch.dir, ms);

    // down: as they are, the state and waiting edits in the summary
    let state = json!({"type":"editor-state","state":"ok","rev":1,"saved_rev":1});
    fake.says(state.clone());
    assert_eq!(client.event(), state);
    assert_eq!(
        client.next_updated(),
        Outbound::SessionUpdated {
            session: session.clone(),
            summary: json!({"path":"docs/a.md","microspace":"ms","state":"ok"}),
        }
    );

    // up: the writer's edit, with the harness's tag
    client.input(&session, edit());
    wait_for("the edit", || !fake.received_all().is_empty());
    let mut tagged = edit();
    tagged["tag"] = client.0.id().to_string().into();
    assert_eq!(sent_up(&fake), [tagged]);
    let changes = json!({"type":"editor-changes","rev":2,"base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}],"origin":"writer"});
    fake.says(changes.clone());
    assert_eq!(client.event(), changes);
    assert_eq!(
        client.next_updated(),
        Outbound::SessionUpdated {
            session: session.clone(),
            summary: json!({"path":"docs/a.md","microspace":"ms","state":"ok","unsaved":true}),
        }
    );

    // its save: a tag of the harness's own, and its own back on the answer
    client.input(&session, json!({"type":"editor-save","tag":"s1"}));
    wait_for("the save", || fake.received_all().len() == 2);
    assert_eq!(
        sent_up(&fake)[1],
        json!({"type":"editor-save","tag":"save-1"})
    );
    fake.says(json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m","tag":"save-1"}));
    assert_eq!(
        client.event(),
        json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m","tag":"s1"})
    );

    // nothing but editor frames goes up (a conversation's lines go to the
    // file's agent: tests/files.rs)
    client.input(&session, json!({"type":"editor-close"}));
    assert!(client.error().contains("only `stop` closes it"));

    // a front end's stop saves first, and it is forgotten
    assert_eq!(rig.remembered_editors(), ["ms/docs/a.md"]);
    assert!(Remembered::read(rig.root.path())
        .unwrap()
        .viewers
        .is_empty());
    client.send(json!({"type":"stop","session":session}));
    assert!(matches!(client.next(), Outbound::Stopped { .. }));
    assert_eq!(client.next(), ending(&session, EndReason::Stopped));
    assert_eq!(
        sent_up(&fake).last(),
        Some(&json!({"type":"editor-save","if_present":true}))
    );
    assert!(fake.closed());
    assert!(rig.remembered_editors().is_empty());
}

#[test]
fn a_file_has_one_editor_and_a_viewer_beside_it() {
    let rig = editor_rig();
    let a = rig.client();
    let (session, _) = rig.edit(&a, "docs/a.md");
    let b = rig.client();

    // another client, by another spelling: it joins, and reads
    b.send(json!({"type":"start","req":"again","kind":"editor","location":"ms/docs","payload":{"path":"./x/../a.md"}}));
    let joined = |req: &str| Outbound::Attached {
        req: Some(req.into()),
        session: session.clone(),
        kind: "editor".into(),
        location: "ms/docs".into(),
    };
    assert_eq!(b.next(), joined("again"));
    assert_eq!(b.event(), role("reader"));
    // the writer opening it again is shown it, and told it still writes
    a.send(start("docs/a.md"));
    assert_eq!(a.next(), joined("e"));
    assert_eq!(a.event(), role("writer"));
    assert_eq!(rig.spawned(), 1);

    // a viewer of the same file is a session of its own
    a.send(json!({"type":"start","kind":"viewer","location":"ms","payload":{"path":"docs/a.md"}}));
    let Outbound::Started {
        session: viewer,
        kind,
        ..
    } = a.next()
    else {
        panic!("no viewer")
    };
    assert_eq!(kind, "viewer");
    assert_ne!(viewer, session);
    assert_eq!(rig.spawned(), 2);
    assert_eq!(rig.fake(1).launch.args[0], "--open-file-viewer");
    let kept = Remembered::read(rig.root.path()).unwrap();
    assert_eq!(
        (kept.viewers, kept.editors),
        (
            vec!["ms/docs/a.md".to_owned()],
            vec!["ms/docs/a.md".to_owned()]
        )
    );
}

#[test]
fn a_reader_takes_over_once_the_writers_edits_are_saved() {
    let rig = editor_rig();
    let a = rig.client();
    let (session, fake) = rig.edit(&a, "docs/a.md");
    let b = rig.client();
    b.attach(&session);
    assert_eq!(b.event(), role("reader"));

    // a reader's edit is dropped; its refresh goes up
    b.input(&session, edit());
    b.input(&session, json!({"type":"editor-refresh"}));
    wait_for("the refresh", || !fake.received_all().is_empty());
    assert_eq!(
        sent_up(&fake),
        [json!({"type":"editor-refresh","tag":b.0.id().to_string()})]
    );

    // taking over: the harness's own save goes up, and the old writer's
    // edits are dropped meanwhile
    b.input(&session, json!({"type":"editor-take-over"}));
    a.input(&session, edit());
    b.quiet();
    a.quiet();
    assert_eq!(
        sent_up(&fake)[1..],
        [json!({"type":"editor-save","if_present":true,"tag":"save-1"})]
    );

    // its answer goes to both, and the role moves
    fake.says(json!({"type":"editor-saved","rev":1,"sha256":"ab","modified":"m","tag":"save-1"}));
    let saved = json!({"type":"editor-saved","rev":1,"sha256":"ab","modified":"m"});
    assert_eq!(a.event(), saved);
    assert_eq!(a.event(), role("reader"));
    assert_eq!(b.event(), saved);
    assert_eq!(b.event(), role("writer"));

    b.input(&session, edit());
    a.input(&session, edit());
    a.quiet();
    b.quiet();
    let mut tagged = edit();
    tagged["tag"] = b.0.id().to_string().into();
    assert_eq!(sent_up(&fake)[2..], [tagged]);

    // the writer going: its edits saved, and the role to the one left
    b.0.input.close();
    wait_for("the hand-over's save", || fake.received_all().len() == 4);
    assert_eq!(
        sent_up(&fake)[3],
        json!({"type":"editor-save","if_present":true,"tag":"save-2"})
    );
    fake.says(json!({"type":"editor-saved","rev":2,"sha256":"cd","modified":"m","tag":"save-2"}));
    assert_eq!(a.event()["type"], "editor-saved");
    assert_eq!(a.event(), role("writer"));
}

#[test]
fn an_agent_opens_an_editor_and_every_agent_there_is_told() {
    let rig = editor_rig();
    std::fs::create_dir_all(rig.root.path().join("ms2/.microspace")).unwrap();
    std::fs::write(rig.root.path().join("ms2/x.md"), "x\n").unwrap();
    let client = rig.client();
    let (agent, mica) = rig.start(&client);
    // the harness line names the feature; nothing is open, so no editors line
    assert_eq!(sent_up(&mica)[0]["features"][1], "editor");
    assert!(editors_lines(&mica).is_empty());

    // its `open-file-editor` is relayed, and opens an editor no one watches
    let open = json!({"type":"open-file-editor","path":"docs/a.md"});
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    let Outbound::SessionStarted {
        session: editor,
        kind,
        location,
        ..
    } = client.next()
    else {
        panic!("no editor")
    };
    assert_eq!((kind.as_str(), location.as_str()), ("editor", "ms/docs"));
    assert_eq!(
        rig.fake(1).launch.args[..2],
        ["--open-file-editor", "docs/a.md"]
    );
    assert_eq!(client.listed("editor")[0].watchers, 0);
    assert_eq!(rig.remembered_editors(), ["ms/docs/a.md"]);
    assert_eq!(
        editors_lines(&mica),
        [json!({"type":"editors","paths":["docs/a.md"]})]
    );

    // open already: nothing new; one it can't open: the agent's watchers hear why
    mica.says(open.clone());
    assert_eq!(client.event(), open);
    let bad = json!({"type":"open-file-editor","path":"../file"});
    mica.says(bad.clone());
    assert_eq!(client.event(), bad);
    let Outbound::Diagnostic { session, text } = client.next() else {
        panic!("no diagnostic")
    };
    assert_eq!(session, agent);
    assert!(
        text.starts_with("can't open an editor for \"../file\":"),
        "{text}"
    );
    assert_eq!(rig.spawned(), 2);

    // an agent started later is told at once, after the harness line
    let (_, later) = rig.start(&client);
    let told = sent_up(&later);
    assert_eq!(told[0]["type"], "harness");
    assert_eq!(told[1], json!({"type":"editors","paths":["docs/a.md"]}));

    // an editor in another microspace is not this one's
    client.send(json!({"type":"start","kind":"editor","location":"ms2","payload":{"path":"x.md"}}));
    assert!(matches!(client.next(), Outbound::Started { .. }));
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    assert_eq!(client.event(), role("writer"));
    client.quiet();
    assert_eq!(editors_lines(&mica).len(), 1);

    // nothing MICA says closes it, nor the agent ending
    mica.says(json!({"type":"stop","session":editor}));
    client.send(json!({"type":"stop","session":agent}));
    loop {
        if client.next() == ending(&agent, EndReason::Stopped) {
            break;
        }
    }
    assert!(!rig.fake(1).closed());

    // the first to attach to it writes
    client.attach(&editor);
    assert_eq!(client.event(), role("writer"));
    client.send(json!({"type":"detach","session":editor}));
    assert!(matches!(client.next(), Outbound::Detached { .. }));
    assert!(!rig.fake(1).closed(), "it stays with no watcher");

    // a front end's stop closes it, and the agents left are told
    client.send(json!({"type":"stop","session":editor}));
    loop {
        if client.next() == ending(&editor, EndReason::Stopped) {
            break;
        }
    }
    assert!(rig.fake(1).closed());
    assert_eq!(
        editors_lines(&later).last(),
        Some(&json!({"type":"editors","paths":[]}))
    );
    assert!(rig
        .remembered_editors()
        .iter()
        .all(|path| path != "ms/docs/a.md"));
}

#[test]
fn the_open_editors_are_reopened_by_the_next_harness() {
    let rig = editor_rig();
    let client = rig.client();
    let (_, fake) = rig.edit(&client, "docs/a.md");

    // the harness stopping saves and closes it, and keeps it in mind
    let root = rig.shutdown_keeping_root();
    assert_eq!(
        sent_up(&fake).last(),
        Some(&json!({"type":"editor-save","if_present":true}))
    );
    assert!(fake.closed());
    assert_eq!(
        Remembered::read(root.path()).unwrap().editors,
        ["ms/docs/a.md"]
    );

    let rig = Rig::over(root, |_| {});
    let client = rig.client();
    let open = client.listed("editor");
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].location, "ms/docs");
    assert_eq!(open[0].watchers, 0);
    assert_eq!(rig.fake(0).launch.args[0], "--open-file-editor");
    // nobody writes it yet: the first to attach does
    client.attach(&open[0].session);
    assert_eq!(client.event(), role("writer"));
}
