//! An anonymous harness: no macrospace root, its microspaces the folders
//! macroscope lists, each location a folder's absolute path; no mover, no
//! mail.

use super::*;
use macroharness_spaces::microspaces::canonical_folder;
use macroharness_wire::wire::MicrospaceInfo;

/// an anonymous hub listing the rig's `ms` (and nothing else)
fn anonymous_rig() -> Rig {
    Rig::with(|settings| {
        let ms = settings.root.join("ms").display().to_string();
        settings.anonymous = true;
        settings.folders = vec![canonical_folder(&ms).unwrap()];
        settings.state_dir = settings.root.join("state");
        // asked for, but an anonymous harness has no mail
        settings.mail_prompts = true;
    })
}

impl Rig {
    /// a folder in the rig's directory, as its canonical location
    fn folder(&self, at: &str) -> String {
        let dir = self.root.path().join(at);
        std::fs::create_dir_all(&dir).unwrap();
        canonical_folder(&dir.display().to_string()).unwrap()
    }
}

fn listed(location: &str, plain: bool) -> MicrospaceInfo {
    MicrospaceInfo {
        location: location.into(),
        name: std::path::Path::new(location)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        plain,
        ..MicrospaceInfo::default()
    }
}

#[test]
fn hello_says_anonymous_and_names_no_root_and_no_mover() {
    let rig = anonymous_rig();
    let client = rig.handle.connect();
    let Some(Outbound::Hello {
        root,
        anonymous,
        kinds,
        ..
    }) = client.recv_timeout(WAIT)
    else {
        panic!("not hello")
    };
    assert_eq!(root, None);
    assert!(anonymous);
    assert_eq!(
        kinds,
        ["agent", "resume", "terminal", "viewer", "editor"],
        "no mover"
    );
}

#[test]
fn microspaces_are_the_listed_folders_and_adding_one_tells_every_client() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let plain = rig.folder("plain");
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"microspaces","req":"m"}));
    assert_eq!(
        a.next(),
        Outbound::Microspaces {
            req: Some("m".into()),
            items: vec![listed(&ms, false)]
        }
    );

    // added by a path through a symlink: listed by its real one
    let alias = rig.root.path().join("alias");
    std::os::unix::fs::symlink(&plain, &alias).unwrap();
    a.send(json!({"type":"add-folder","req":"f","path":alias}));
    assert_eq!(
        a.next(),
        Outbound::FolderAdded {
            req: Some("f".into()),
            location: plain.clone()
        }
    );
    let mut both = vec![listed(&ms, false), listed(&plain, true)];
    both.sort_by(|x, y| x.location.cmp(&y.location));
    let changed = Outbound::MicrospacesChanged {
        items: both.clone(),
    };
    assert_eq!(a.next(), changed);
    assert_eq!(b.next(), changed);

    // again: answered, nothing changes
    a.send(json!({"type":"add-folder","path":plain}));
    assert!(matches!(a.next(), Outbound::FolderAdded { .. }));
    a.quiet();
    b.quiet();

    // not a folder to list
    a.send(json!({"type":"add-folder","path":"relative"}));
    assert!(a.error().contains("not an absolute path"));
    let file = rig.root.path().join("file");
    a.send(json!({"type":"add-folder","path":file}));
    assert!(a.error().contains("not a directory"));
    let missing = rig.root.path().join("missing");
    a.send(json!({"type":"add-folder","path":missing}));
    assert!(a.error().contains("missing"));

    a.send(json!({"type":"microspaces"}));
    assert_eq!(
        a.next(),
        Outbound::Microspaces {
            req: None,
            items: both
        }
    );
}

#[test]
fn sessions_start_in_a_listed_folder_only_and_never_a_mover() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let plain = rig.folder("plain");
    let client = rig.client();

    // an agent, by the folder's location: MICA runs there
    client.send(json!({"type":"start","kind":"agent","location":ms}));
    let Outbound::Started { location, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(location, ms);
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(0).launch.dir, PathBuf::from(&ms));
    assert_eq!(rig.fake(0).launch.args, ["--anonymous", "-"]);

    // a path that leads there names the same location
    let roundabout = format!("{ms}/docs/..");
    client.send(json!({"type":"start","kind":"terminal","location":roundabout}));
    let Outbound::Started { location, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(location, ms);
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    // its size, the starter in control
    assert!(matches!(client.next(), Outbound::Event { .. }));

    // a folder that isn't listed, or a relative location, is refused
    client.send(json!({"type":"start","kind":"terminal","location":plain}));
    assert!(client.error().contains("is not a listed folder"));
    client.send(json!({"type":"start","kind":"terminal","location":"ms"}));
    assert!(client.error().contains("is not a listed folder"));

    // listed plain: an agent starts with MICA --anonymous (resuming too),
    // and a terminal
    client.send(json!({"type":"add-folder","path":plain}));
    assert!(matches!(client.next(), Outbound::FolderAdded { .. }));
    assert!(matches!(client.next(), Outbound::MicrospacesChanged { .. }));
    client.send(json!({"type":"start","kind":"agent","location":plain,
        "payload":{"conversation":"tabs"}}));
    let Outbound::Started { location, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(location, plain);
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    let agent = rig.fake(2);
    assert_eq!(agent.launch.dir, PathBuf::from(&plain));
    assert_eq!(agent.launch.args, ["--anonymous", "tabs"]);
    client.send(json!({"type":"start","kind":"terminal","location":plain}));
    assert!(matches!(client.next(), Outbound::Started { .. }));
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    assert!(matches!(client.next(), Outbound::Event { .. }));

    client.send(json!({"type":"start","kind":"mover","location":ms}));
    assert_eq!(client.error(), "no mover without a macrospace");
}

#[test]
fn a_folder_comes_off_the_list_once_its_sessions_are_gone() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"start","kind":"terminal","location":ms}));
    let Outbound::Started { session, .. } = a.next() else {
        panic!("not started")
    };
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    assert!(matches!(a.next(), Outbound::Event { .. }));
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));

    a.send(json!({"type":"remove-folder","req":"x","location":ms}));
    let message = a.error();
    assert!(message.contains(&session), "{message}");
    assert!(message.contains("stop them first"), "{message}");

    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));
    assert!(matches!(a.next(), Outbound::SessionEnding { .. }));
    assert!(matches!(a.next(), Outbound::SessionEnded { .. }));
    assert!(matches!(b.next(), Outbound::SessionEnding { .. }));
    assert!(matches!(b.next(), Outbound::SessionEnded { .. }));

    a.send(json!({"type":"remove-folder","req":"x","location":ms}));
    assert_eq!(
        a.next(),
        Outbound::FolderRemoved {
            req: Some("x".into()),
            location: ms.clone()
        }
    );
    let changed = Outbound::MicrospacesChanged { items: vec![] };
    assert_eq!(a.next(), changed);
    assert_eq!(b.next(), changed);

    a.send(json!({"type":"remove-folder","location":ms}));
    assert!(a.error().contains("is not a listed folder"));
}

#[test]
fn only_a_local_client_of_an_anonymous_harness_changes_the_list() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let remote = rig.remote();
    remote.send(json!({"type":"add-folder","path":ms}));
    assert_eq!(remote.error(), "a remote client can't add-folder");
    remote.send(json!({"type":"remove-folder","location":ms}));
    assert_eq!(remote.error(), "a remote client can't remove-folder");

    let rig = Rig::new();
    let client = rig.client();
    let ms = rig.folder("ms");
    client.send(json!({"type":"add-folder","path":ms}));
    assert!(client.error().contains("needs an anonymous harness"));
    client.send(json!({"type":"remove-folder","location":ms}));
    assert!(client.error().contains("needs an anonymous harness"));
}

#[test]
fn conversations_are_the_listed_folders_and_there_is_no_mail() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let plain = rig.folder("plain");
    let convo = rig
        .root
        .path()
        .join("ms/.microspace/convos/2026-11-05-100000+1100-tabs");
    std::fs::create_dir_all(&convo).unwrap();
    // the plain folder's, in its anonymous state dir (as MICA keeps them)
    let state = rig.root.path().join("state");
    let notes =
        conversations::anonymous_directory(&state, &plain).join("2026-11-06-090000+1100-notes");
    std::fs::create_dir_all(&notes).unwrap();
    assert!(notes.starts_with(state.join("anonymous")));
    let client = rig.client();
    client.send(json!({"type":"add-folder","path":plain}));
    assert!(matches!(client.next(), Outbound::FolderAdded { .. }));
    assert!(matches!(client.next(), Outbound::MicrospacesChanged { .. }));

    client.send(json!({"type":"conversations"}));
    let Outbound::Conversations { items, .. } = client.next() else {
        panic!("not conversations")
    };
    let listed: Vec<(&str, &str, bool)> = items
        .iter()
        .map(|item| {
            (
                item.location.as_str(),
                item.short.as_str(),
                item.session.is_some(),
            )
        })
        .collect();
    let mut expected = vec![
        (ms.as_str(), "tabs", false),
        (plain.as_str(), "notes", false),
    ];
    expected.sort();
    assert_eq!(listed, expected);

    // an agent in the plain folder, on that conversation: listed as running it
    client.send(json!({"type":"start","kind":"agent","location":plain,
        "payload":{"conversation":"notes"}}));
    let Outbound::Started { session, .. } = client.next() else {
        panic!("not started")
    };
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    rig.fake(0).says(json!({"type":"conversation-changed",
        "stamp":"2026-11-06-090000+1100","id":"notes"}));
    assert_eq!(client.event()["type"], "conversation-changed");
    client.send(json!({"type":"conversations","location":plain}));
    let Outbound::Conversations { items, .. } = client.next() else {
        panic!("not conversations")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "2026-11-06-090000+1100-notes");
    assert_eq!(items[0].session.as_deref(), Some(session.as_str()));

    // a plain folder with none has none
    let empty = rig.folder("empty");
    client.send(json!({"type":"add-folder","path":empty}));
    assert!(matches!(client.next(), Outbound::FolderAdded { .. }));
    assert!(matches!(client.next(), Outbound::MicrospacesChanged { .. }));
    client.send(json!({"type":"conversations","location":empty}));
    assert_eq!(
        client.next(),
        Outbound::Conversations {
            req: None,
            items: vec![]
        }
    );
    // one whose `.microspace` is a link is no microspace: its state dir's (none), never the link's
    let linked = rig.folder("linked");
    std::os::unix::fs::symlink(
        rig.root.path().join("ms/.microspace"),
        rig.root.path().join("linked/.microspace"),
    )
    .unwrap();
    client.send(json!({"type":"add-folder","path":linked}));
    assert!(matches!(client.next(), Outbound::FolderAdded { .. }));
    assert!(matches!(client.next(), Outbound::MicrospacesChanged { .. }));
    client.send(json!({"type":"conversations","location":linked}));
    assert_eq!(
        client.next(),
        Outbound::Conversations {
            req: None,
            items: vec![]
        }
    );
    client.send(json!({"type":"conversations","location":"ms"}));
    assert!(client.error().contains("is not a listed folder"));

    client.send(json!({"type":"nominate","location":ms,"conversation":"tabs"}));
    assert_eq!(client.error(), "no mail without a macrospace");
    assert!(rig.recipients.changes().is_empty());
}

#[test]
fn a_viewer_belongs_to_the_listed_folder_holding_its_file() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    std::fs::create_dir_all(rig.root.path().join(".macrospace")).unwrap();
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    let client = rig.client();
    client
        .send(json!({"type":"start","kind":"viewer","location":ms,"payload":{"path":"docs/a.md"}}));
    let Outbound::Started { location, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(location, format!("{ms}/docs"), "the file's folder");
    let Outbound::SessionStarted { summary, .. } = client.next() else {
        panic!("not announced")
    };
    assert_eq!(
        summary,
        Some(Box::new(
            json!({"path":"docs/a.md","microspace":ms})
        ))
    );
    let launch = rig.fake(0).launch;
    assert_eq!(
        launch.args,
        [
            "--open-file-viewer",
            "docs/a.md",
            "--microspace",
            ms.as_str()
        ]
    );

    // its folder stays listed while it is open
    client.send(json!({"type":"remove-folder","location":ms}));
    assert!(client.error().contains("has sessions running"));
    // a file in no listed folder is refused
    client.send(json!({"type":"start","kind":"viewer","location":ms,"payload":{"path":"../file"}}));
    assert!(client.error().contains("is not a file within the location"));
    // with no macrospace, nothing is remembered
    client.quiet();
    assert!(!macroharness_sessions::viewer::Remembered::file(rig.root.path()).exists());
}

#[test]
fn an_anonymous_agent_is_not_offered_pacing_and_its_pacing_set_is_refused() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let client = rig.client();
    client.send(json!({"type":"start","kind":"agent","location":ms}));
    assert!(matches!(client.next(), Outbound::Started { .. }));
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    let mica = rig.fake(0);
    let harness: Value = serde_json::from_str(&mica.received_all()[0]).unwrap();
    assert!(!harness["features"].as_array().unwrap().contains(&json!("pacing")), "{harness}");
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"economy"}));
    let said = super::starting::answer(&mica, "p1");
    assert_eq!(said["type"], "pacing-answer", "{said}");
    assert_eq!(said["ok"], false, "{said}");
    assert_eq!(said["detail"], "the session was not offered pacing", "{said}");
}

#[test]
fn an_agent_there_is_refused_start_agent_for_want_of_a_macrospace() {
    let rig = anonymous_rig();
    let ms = rig.folder("ms");
    let client = rig.client();
    client.send(json!({"type":"start","kind":"agent","location":ms}));
    assert!(matches!(client.next(), Outbound::Started { .. }));
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    let mica = rig.fake(0);
    super::starting::ask(&mica, json!({}));
    let said = super::starting::answer(&mica, "s1");
    assert_eq!(said["type"], "start-refused", "{said}");
    assert_eq!(said["reason"], "not-offered", "{said}");
    assert!(said["detail"].as_str().unwrap().contains("anonymous"), "{said}");
}
