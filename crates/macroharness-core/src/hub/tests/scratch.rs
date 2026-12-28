//! Scratch microspaces through the hub (fx-microprotocol's docs/scratch.md),
//! the scratch macrospace in a temporary folder of the rig's: `scratch-new`
//! starting a new agent in the one scratch microspace (made on first use);
//! the list, its rows last; a harness rooted at the scratch macrospace; an
//! anonymous harness serving them too.

use std::path::Path;

use microprotocol::scratch::Refusal;

use super::*;
use macroharness_spaces::microspaces::canonical_folder;
use macroharness_spaces::scratch::Trasher;
use macroharness_wire::wire::MicrospaceInfo;

/// the Trash, as the tests see it: each folder noted and removed
#[derive(Clone, Default)]
pub(super) struct FakeTrasher {
    trashed: Arc<Mutex<Vec<PathBuf>>>,
}

impl Trasher for FakeTrasher {
    fn trash(&mut self, path: &Path) -> Result<(), String> {
        std::fs::remove_dir_all(path).map_err(|err| err.to_string())?;
        self.trashed.lock().unwrap().push(path.to_owned());
        Ok(())
    }
}

impl FakeTrasher {
    fn trashed(&self) -> Vec<PathBuf> {
        self.trashed.lock().unwrap().clone()
    }
}

/// the next `microspaces-changed`'s items
fn changed(client: &Watcher) -> Vec<MicrospaceInfo> {
    match client.next() {
        Outbound::MicrospacesChanged { items } => items,
        other => panic!("not microspaces-changed: {other:?}"),
    }
}

fn refusal(client: &Watcher) -> Refusal {
    match client.next() {
        Outbound::ScratchRefused { reason, .. } => reason,
        other => panic!("not a refusal: {other:?}"),
    }
}

impl Rig {
    /// `client` makes a scratch microspace: its location, its agent
    /// session, and its fake MICA
    pub(super) fn scratch_new(
        &self,
        client: &Watcher,
        name: Option<&str>,
    ) -> (String, String, Fake) {
        client.send(json!({"type":"scratch-new","req":"n","name":name}));
        let items = changed(client);
        let Outbound::ScratchMade {
            req,
            location,
            name: folder,
            session,
        } = client.next()
        else {
            panic!("not made")
        };
        assert_eq!(req.as_deref(), Some("n"));
        assert_eq!(Path::new(&location).file_name().unwrap(), &*folder);
        assert!(
            items
                .iter()
                .any(|item| item.location == location && item.scratch),
            "its row is there before the answer"
        );
        assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
        let mica = self.spawner.spawned.lock().unwrap().last().unwrap().clone();
        (location, session, mica)
    }

    fn scratch_home(&self) -> PathBuf {
        self.scratch.path().join("scratch")
    }
}

#[test]
fn scratch_new_starts_a_new_agent_in_the_one_scratch_microspace() {
    let rig = Rig::new();
    let client = rig.client();
    let (location, session, mica) = rig.scratch_new(&client, Some("Trip plans: Japan!"));
    let dir = PathBuf::from(&location);
    assert!(dir.is_absolute());
    assert_eq!(
        dir,
        rig.scratch_home().canonicalize().unwrap().join("scratch")
    );
    assert!(
        mica.launch
            .args
            .windows(2)
            .any(|pair| pair == ["--name", "Trip plans: Japan!"]),
        "the agent named as asked: {:?}",
        mica.launch.args
    );
    assert!(dir.join(".microspace/config.toml").is_file());
    assert!(dir.join(".microspace/AGENTS.md").is_file());
    assert!(dir.join("tmp").is_dir());
    assert!(
        rig.scratch_home().join(".macrospace/config.toml").is_file(),
        "the scratch macrospace, made on first use"
    );
    assert_eq!(mica.launch.dir, dir);
    assert!(!mica.launch.args.contains(&"--anonymous".to_owned()));
    let harness: Value = serde_json::from_str(&mica.received_all()[0]).unwrap();
    assert_eq!(harness["type"], "harness");

    // listed last, marked
    let convo = dir.join(".microspace/convos/2026-11-14-101500+1100-japan");
    std::fs::create_dir_all(&convo).unwrap();
    std::fs::write(
        convo.join("meta.json"),
        r#"{"format":"mica-conversation-meta","version":2,"name":"Japan, in May"}"#,
    )
    .unwrap();
    client.send(json!({"type":"microspaces","req":"m"}));
    let Outbound::Microspaces { items, .. } = client.next() else {
        panic!("not the list")
    };
    let rows: Vec<(String, bool)> = items
        .iter()
        .map(|item| (item.location.clone(), item.scratch))
        .collect();
    assert_eq!(rows, [("ms".to_owned(), false), (location.clone(), true)]);

    // the session is an agent's like any other, at its absolute location
    client.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = client.next() else {
        panic!("not the sessions")
    };
    assert_eq!(
        (sessions[0].session.clone(), sessions[0].location.clone()),
        (session, location.clone())
    );
    // and a terminal starts in it too, or in a folder of it
    std::fs::create_dir_all(dir.join("notes")).unwrap();
    let notes = dir.join("notes").display().to_string();
    client.send(json!({"type":"start","kind":"terminal","location":notes}));
    let Outbound::Started { location: at, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(at, notes);

    // its conversations, by its location
    client.send(json!({"type":"conversations","location":location}));
    let line = client.next_skipping_starts();
    let Outbound::Conversations { items, .. } = line else {
        panic!("not the conversations: {line:?}")
    };
    assert_eq!(items[0].id, "2026-11-14-101500+1100-japan");

    // a second, unnamed, in the same microspace; a name that makes none, or
    // one an agent there has (by its slug), is refused
    let (unnamed, _, unnamed_mica) = rig.scratch_new(&client, None);
    assert_eq!(unnamed, location, "one microspace for every scratch agent");
    assert!(!unnamed_mica.launch.args.contains(&"--name".to_owned()));
    client.send(json!({"type":"scratch-new","name":"!!!"}));
    assert_eq!(refusal(&client), Refusal::BadName);
    client.send(json!({"type":"scratch-new","name":"Japan"}));
    assert_eq!(refusal(&client), Refusal::Exists, "name taken");
    assert!(!mica.closed() && !unnamed_mica.closed());
}

#[test]
fn an_anonymous_harness_serves_scratch_microspaces_too() {
    let rig = Rig::with(|settings| {
        let ms = settings.root.join("ms").display().to_string();
        settings.anonymous = true;
        settings.folders = vec![canonical_folder(&ms).unwrap()];
        settings.state_dir = settings.root.join("state");
    });
    let client = rig.client();
    let (_, _, mica) = rig.scratch_new(&client, None);
    assert!(
        !mica.launch.args.contains(&"--anonymous".to_owned()),
        "a scratch microspace is a real one"
    );
}

impl Watcher {
    /// the next line, past a new session's `session-started` and its first
    /// events (a terminal's size, say)
    fn next_skipping_starts(&self) -> Outbound {
        loop {
            match self.next() {
                Outbound::SessionStarted { .. } | Outbound::Event { .. } => {}
                line => return line,
            }
        }
    }
}

/// a harness rooted at the scratch macrospace itself
fn rooted() -> Rig {
    Rig::with(|settings| settings.scratch = settings.root.clone())
}

/// `client` makes a scratch microspace in a rooted harness: its location,
/// the list sent first, its session and its fake MICA
fn rooted_new(rig: &Rig, client: &Watcher, name: &str) -> (String, Vec<MicrospaceInfo>, Fake) {
    client.send(json!({"type":"scratch-new","req":"n","name":name}));
    let items = changed(client);
    let Outbound::ScratchMade {
        location,
        name: folder,
        ..
    } = client.next()
    else {
        panic!("not made")
    };
    assert_eq!(location, folder, "the relative location");
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
    let mica = rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
    (location, items, mica)
}

#[test]
fn rooted_at_the_scratch_macrospace_each_microspace_is_listed_once_and_relative() {
    let rig = rooted();
    let client = rig.client();
    let (location, items, mica) = rooted_new(&rig, &client, "notes");
    let rows: Vec<_> = items
        .iter()
        .map(|item| (item.location.as_str(), item.scratch))
        .collect();
    assert_eq!(rows, [(&*location, false)], "once, not marked scratch");
    assert!(rig.root.path().join(&location).join(".microspace").is_dir());
    // the root's other microspace, an older scratch folder there, was
    // merged into scratch/ at the start and put in the Bin
    assert_eq!(rig.trasher.trashed(), [rig.root.path().join("ms")]);
    assert!(!mica.closed());
}

#[test]
fn rooted_at_the_scratch_macrospace_a_start_by_absolute_path_gets_the_relative_location() {
    let rig = rooted();
    let client = rig.client();
    let (location, ..) = rooted_new(&rig, &client, "notes");
    let absolute = rig.root.path().join(&location).display().to_string();
    client.send(json!({"type":"start","kind":"agent","location":absolute}));
    let Outbound::Started { location: started, .. } = client.next() else {
        panic!("not started")
    };
    assert_eq!(started, location, "the relative location");
}

#[test]
fn rooted_at_the_scratch_macrospace_a_location_through_a_link_is_refused() {
    let rig = rooted();
    let client = rig.client();
    std::os::unix::fs::symlink(rig.root.path().join("ms"), rig.root.path().join("via")).unwrap();
    let absolute = rig.root.path().join("via").display().to_string();
    for location in ["via", absolute.as_str()] {
        client.send(json!({"type":"start","kind":"agent","location":location}));
        let error = client.error();
        assert!(error.contains("is outside the macrospace") && error.contains("is a link"), "{location}: {error}");
    }
    assert!(rig.spawner.spawned.lock().unwrap().is_empty());
}
