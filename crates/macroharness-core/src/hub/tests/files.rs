//! Files through the hub (the one-kind-of-agent design): a file's view runs
//! no agent; an agent attached to the file (its package's `about`) has its
//! `view-input` go to the file's editor, marked as the conversation's, and
//! the editor's answers come back to it as `view-event`, or a `diagnostic`
//! when no editor is open; the editor is asked for an `editor-refresh` for
//! the agent when it opens, when the agent's file is first known (a
//! resumed agent's, read at its start, at its first output), and at a
//! re-executed MICA's new hello (and told the open editors afresh); two
//! agents on one file both hear its editor; an editor closing is told to
//! the agent; an agent's own move retargets the editor and restarts a
//! viewer; a move on disk keeps the link, and the editor
//! follows it (`editor-retarget`); a vanished file orphans its
//! conversation, a `git stash` and back doesn't; `relink` of an orphan, of
//! a lost package and of a folder conversation (idle, or its live session
//! stopped first and restarted in place), each refusal with its reason; `conversations` items
//! carry `about`.

use microprotocol::file_session::{About, FileId, RelinkReason};

use super::viewer::sent_up;
use super::*;
use macroharness_spaces::files;

pub(super) const A: &str = "2026-11-13-100000+1100";
pub(super) const B: &str = "2026-11-13-120000+1100";

pub(super) fn convos(root: &Path) -> PathBuf {
    root.join("ms/.microspace/convos")
}

/// a conversation with `about` in `ms`, and the index with it, as MICA
/// writes them
pub(super) fn conversation(root: &Path, id: &str, about: &About) {
    conversation_in(&convos(root), id, about);
}

/// a conversation with `about` in the convos folder `convos`, and the index
/// with it, as MICA writes them
pub(super) fn conversation_in(convos: &Path, id: &str, about: &About) {
    let dir = convos.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"about":about});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    let index = microharness_convos::Store::new(convos.to_path_buf()).rebuild_files_index();
    files::save_index(convos, &index).unwrap();
}

/// `ms`'s index of files and their conversations
pub(super) fn index(root: &Path) -> BTreeMap<String, String> {
    files::load_index(&convos(root)).files
}

/// 134333: the poll of the files cost about 100 ms a pass with 63 sessions,
/// so it is not run every few seconds
#[test]
fn the_files_poll_is_not_every_few_seconds() {
    assert!(Settings::DEFAULT_FOLLOW >= Duration::from_secs(30));
}

fn edit_line() -> Value {
    json!({"type":"editor-edit","base_rev":1,"changes":[{"from":0,"to":0,"text":"x"}]})
}

/// a rig with `ms/docs/a.md`, and its timers following files every
/// `follow`, a missing one searched for after `grace`
pub(super) fn files_rig(follow: Duration, grace: Duration) -> Rig {
    let rig = Rig::with(|settings| {
        settings.follow = follow;
        settings.vanish_grace = grace;
    });
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    // the hub's pass over the file records as it starts runs before it
    // serves anyone: once a hello comes, a test's own setup can't race it
    drop(rig.client());
    rig
}

/// an agent session attached to `docs/a.md` (its package
/// `docs/a.md.agent-test`, stamp `A`), started by `client`, at its prompt
pub(super) fn attached_agent(rig: &Rig, client: &Watcher) -> (String, Fake) {
    file_package(rig.root.path(), "docs/a.md.agent-test", A);
    let (session, mica) = rig.start(client);
    mica.says(json!({"type":"conversation-changed","id":"a.md","stamp":A}));
    client.event();
    mica.says(prompt());
    client.event();
    (session, mica)
}

/// the lines of `kind` sent up to `fake`, in order
fn sent_of(fake: &Fake, kind: &str) -> Vec<Value> {
    sent_up(fake)
        .into_iter()
        .filter(|line| line["type"] == kind)
        .collect()
}

fn saved() -> Value {
    json!({"type":"editor-saved","rev":2,"sha256":"ab","modified":"m","tag":"0"})
}

#[test]
fn an_agents_frames_go_to_its_files_editor_and_the_editors_answers_come_back() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_agent, mica) = attached_agent(&rig, &client);
    let (session, view) = rig.edit(&client, "docs/a.md");

    // the editor opening on the agent's file: a refresh asked for the agent
    wait_for("the refresh", || !sent_of(&view, "editor-refresh").is_empty());
    assert_eq!(
        sent_of(&view, "editor-refresh"),
        [json!({"type":"editor-refresh","tag":"0"})]
    );

    // MICA's edit: marked as the conversation's, with its own tag
    mica.says(json!({"type":"view-input","payload":edit_line()}));
    wait_for("the edit", || !sent_of(&view, "editor-edit").is_empty());
    let up = &sent_of(&view, "editor-edit")[0];
    assert_eq!(up["origin"], "conversation");
    assert_eq!(up["tag"], CONVERSATION.to_string());

    // the editor's answer to it: to MICA alone, as a view-event
    view.says(saved());
    wait_for("the answer", || !sent_of(&mica, "view-event").is_empty());
    assert_eq!(
        sent_of(&mica, "view-event")[0]["payload"]["type"],
        "editor-saved"
    );
    client.settle();

    // a front end claiming the conversation's origin: dropped
    let mut claimed = edit_line();
    claimed["origin"] = "conversation".into();
    client.input(&session, claimed);
    wait_for("the claim", || sent_of(&view, "editor-edit").len() == 2);
    let up = &sent_of(&view, "editor-edit")[1];
    assert_eq!(up.get("origin"), None, "{up}");
    assert_eq!(up["tag"], client.0.id().to_string());

    // a frame of MICA's the editor won't take: its watchers are told, and
    // so is MICA, under its frame's own tag (none when it gave none)
    let refusals = |mica: &Fake| -> Vec<Value> {
        sent_of(mica, "view-event")
            .into_iter()
            .filter(|line| line["payload"]["type"] == "diagnostic")
            .map(|line| line["payload"].clone())
            .collect()
    };
    let went_up = sent_up(&view).len();
    for (frame, tag) in [
        (json!({"type":"editor-save","tag":"f9"}), Some("f9")),
        (json!({"type":"editor-edit"}), None),
    ] {
        mica.says(json!({"type":"view-input","payload":frame}));
        let Outbound::Diagnostic { text, .. } = client.next() else {
            panic!("not a diagnostic")
        };
        assert!(text.contains("refused"), "{text}");
        wait_for("MICA told", || {
            refusals(&mica)
                .last()
                .is_some_and(|told| told["text"] == text.as_str())
        });
        let told = refusals(&mica);
        let answer = told.last().unwrap();
        assert_eq!(answer.get("tag").and_then(Value::as_str), tag, "{answer}");
    }
    assert_eq!(refusals(&mica).len(), 2);
    assert_eq!(sent_up(&view).len(), went_up, "nothing went up");
}

#[test]
fn an_agent_with_no_editor_on_its_file_is_told_so_under_its_frames_tag() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_agent, mica) = attached_agent(&rig, &client);
    // a viewer takes no frames
    let (_viewer, view) = rig.view(&client, "docs/a.md");

    mica.says(json!({"type":"view-input","payload":{"type":"editor-save","tag":"s1"}}));
    wait_for("the refusal", || !sent_of(&mica, "view-event").is_empty());
    assert_eq!(
        sent_of(&mica, "view-event")[0]["payload"],
        json!({"type":"diagnostic","text":"no editor is open on the agent's file","tag":"s1"})
    );
    assert!(sent_of(&view, "editor-save").is_empty());
    assert!(sent_of(&view, "editor-refresh").is_empty());
}

#[test]
fn an_agents_file_first_known_with_its_editor_open_asks_the_editor_for_a_refresh() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_editor, view) = rig.edit(&client, "docs/a.md");
    client.settle();
    assert!(sent_of(&view, "editor-refresh").is_empty(), "no agent yet");

    let (_agent, _mica) = attached_agent(&rig, &client);
    wait_for("the refresh", || !sent_of(&view, "editor-refresh").is_empty());
    client.settle();
    assert_eq!(
        sent_of(&view, "editor-refresh"),
        [json!({"type":"editor-refresh","tag":"0"})],
        "once"
    );
}

#[test]
fn a_resumed_attached_agent_asks_its_files_editor_for_a_refresh_at_its_first_output() {
    // its package is read at the start now (113131), so its file is known
    // before MICA says a word: the first output must still ask the refresh
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_editor, view) = rig.edit(&client, "docs/a.md");
    file_package(rig.root.path(), "docs/a.md.agent-test", A);
    client.settle();

    client.send(json!({"type":"start","req":"r","kind":"agent","location":"ms","payload":{"conversation":A}}));
    client.settle();
    let mica = rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
    assert!(sent_of(&view, "editor-refresh").is_empty(), "no output yet");

    mica.says(json!({"type":"conversation-changed","id":"a.md","stamp":A}));
    wait_for("the refresh", || {
        !sent_of(&view, "editor-refresh").is_empty()
    });
    mica.says(prompt());
    client.settle();
    assert_eq!(
        sent_of(&view, "editor-refresh"),
        [json!({"type":"editor-refresh","tag":"0"})],
        "once"
    );
}

#[test]
fn a_files_view_takes_no_agent_input_and_has_no_queue() {
    for kind in ["editor", "viewer"] {
        let rig = files_rig(Duration::ZERO, Duration::ZERO);
        let client = rig.client();
        let (session, _view) = if kind == "editor" {
            rig.edit(&client, "docs/a.md")
        } else {
            rig.view(&client, "docs/a.md")
        };
        for line in [json!("interrupt"), json!({"type":"line","text":"hello file"})] {
            client.input(&session, line);
            let message = client.error();
            assert!(message.contains("a file's view runs no agent"), "{kind}: {message}");
        }
        for request in ["restart-agent", "stop-agent"] {
            client.send(json!({"type":request,"req":"r","session":session}));
            let message = client.error();
            assert!(message.contains("a file's view runs no agent"), "{kind}: {message}");
        }
        client.send(json!({"type":"queue","req":"q","session":session,"text":"x"}));
        let message = client.error();
        assert!(message.contains("has no queue"), "{kind}: {message}");
        assert_eq!(rig.spawned(), 1, "{kind}: the view only");
    }
}

/// the agent's file renamed to `docs/b.md` as MICA's `file-rename` does it:
/// the file moved, the package's `about` written, then `file-moved` said
fn renamed_by_its_agent(rig: &Rig, mica: &Fake) {
    let root = rig.root.path();
    std::fs::rename(root.join("ms/docs/a.md"), root.join("ms/docs/b.md")).unwrap();
    let package = root.join("ms/docs/a.md.agent-test/agent.json");
    let mut agent: Value = serde_json::from_str(&std::fs::read_to_string(&package).unwrap()).unwrap();
    agent["about"] = "b.md".into();
    std::fs::write(&package, agent.to_string()).unwrap();
    mica.says(json!({"type":"file-moved","from":"docs/a.md","to":"docs/b.md"}));
}

#[test]
fn the_agent_moving_its_file_retargets_the_editor() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_agent, mica) = attached_agent(&rig, &client);
    let (session, view) = rig.edit(&client, "docs/a.md");
    client.settle();

    // the same process is told, and keeps its text: nothing restarts
    renamed_by_its_agent(&rig, &mica);
    wait_for("the retarget", || !sent_of(&view, "editor-retarget").is_empty());
    assert_eq!(
        sent_of(&view, "editor-retarget"),
        [json!({"type":"editor-retarget","path":"docs/b.md"})]
    );
    assert_eq!(rig.spawned(), 2, "the agent and the view, no more");
    assert!(!view.closed() && !view.killed(), "the view stays");

    // its answer: to every watcher, and to the agent, now on the new path
    let retargeted =
        json!({"type":"editor-retargeted","from":"docs/a.md","path":"docs/b.md","rev":4});
    view.says(retargeted.clone());
    loop {
        if let Outbound::Event { payload, .. } = client.next() {
            assert_eq!(payload, retargeted);
            break;
        }
    }
    wait_for("MICA told", || {
        sent_of(&mica, "view-event")
            .iter()
            .any(|line| line["payload"] == retargeted)
    });
    client.settle();
    let open = client.listed("editor");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].session, session, "the same session");
    assert_eq!(open[0].summary.as_ref().unwrap()["path"], "docs/b.md");
    assert_eq!(agent_about(&client), "b.md", "the hub follows the package");

    // the harness's own frame, from anyone else: refused
    client.input(&session, json!({"type":"editor-retarget","path":"x.md"}));
    assert!(client.error().contains("harness's own"));
    mica.says(
        json!({"type":"view-input","payload":{"type":"editor-retarget","path":"x.md","tag":"r1"}}),
    );
    let Outbound::Diagnostic { text, .. } = client.next() else {
        panic!("not a diagnostic")
    };
    assert!(text.contains("harness's own"), "{text}");
    assert_eq!(sent_of(&view, "editor-retarget").len(), 1, "nothing more went up");
}

#[test]
fn the_agent_moving_its_file_restarts_a_viewer_on_the_new_path() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_agent, mica) = attached_agent(&rig, &client);
    let (session, view) = rig.view(&client, "docs/a.md");
    client.settle();

    renamed_by_its_agent(&rig, &mica);
    wait_for("the new view", || rig.spawned() == 3);
    let moved = rig.fake(2);
    assert!(
        moved.launch.args.contains(&"docs/b.md".to_owned()),
        "{:?}",
        moved.launch.args
    );
    assert_eq!(moved.events.session(), format!("{session}+view1"));
    assert!(view.closed() || view.killed(), "the old view goes");
    client.settle();
    let open = client.listed("viewer");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].session, session, "the same session");
    assert_eq!(open[0].summary.as_ref().unwrap()["path"], "docs/b.md");
    assert_eq!(agent_about(&client), "b.md", "the hub follows the package");
    assert!(!mica.closed(), "the agent stays");
}

/// the one agent session's `about`, as `list` gives it
fn agent_about(client: &Watcher) -> Value {
    let agents = client.listed("agent");
    assert_eq!(agents.len(), 1, "{agents:?}");
    agents[0].summary.as_ref().unwrap()["about"].clone()
}

/// a kind recorded in the old store's index (`files.toml`'s `kinds`), as an
/// older harness wrote it
fn kind_in_index(root: &Path, path: &str) -> Option<String> {
    let text = std::fs::read_to_string(files::index_file(&convos(root))).ok()?;
    let table: toml::Table = text.parse().ok()?;
    let kind = table.get("kinds")?.get(path)?;
    kind.as_str().map(str::to_owned)
}

#[test]
fn a_file_renamed_while_no_harness_ran_keeps_its_link() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("ms/docs")).unwrap();
    std::fs::write(root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    let id = format!("{A}-notes");
    let linked = files::linked(&root.path().join("ms"), "docs/a.md");
    conversation(root.path(), &id, &linked);
    assert_eq!(index(root.path()).len(), 1, "made from the about");
    std::fs::rename(
        root.path().join("ms/docs/a.md"),
        root.path().join("ms/c.md"),
    )
    .unwrap();

    let rig = Rig::over(root, |_| {});
    let root = rig.root.path();
    wait_for("the check at the start", || {
        index(root).contains_key("c.md")
    });
    // the index is written before the conversation's about: wait for the about too
    wait_for("the conversation's about to follow", || {
        matches!(
            files::about(&convos(root), &id),
            About::File { path, orphaned: false, .. } if path == "c.md"
        )
    });
    let About::File {
        path,
        file_id,
        orphaned,
        ..
    } = files::about(&convos(root), &id)
    else {
        panic!("not a file's")
    };
    assert_eq!((path.as_str(), orphaned), ("c.md", false));
    assert!(file_id
        .unwrap()
        .same_file(&FileId::of(&root.join("ms/c.md")).unwrap()));
}

#[test]
fn a_file_renamed_under_an_open_view_is_followed() {
    let rig = files_rig(Duration::from_millis(20), Duration::from_millis(50));
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    conversation(&root, &id, &files::linked(&root.join("ms"), "docs/a.md"));
    let client = rig.client();
    let (session, view) = rig.edit(&client, "docs/a.md");
    // a kind an older harness recorded
    let toml = files::index_file(&convos(&root));
    let mut text = std::fs::read_to_string(&toml).unwrap();
    text.push_str("\n[kinds]\n\"docs/a.md\" = \"editor\"\n");
    std::fs::write(&toml, text).unwrap();
    assert_eq!(kind_in_index(&root, "docs/a.md").as_deref(), Some("editor"));
    std::fs::rename(root.join("ms/docs/a.md"), root.join("ms/docs/z.md")).unwrap();
    wait_for("the index", || index(&root).contains_key("docs/z.md"));
    // goes with the file
    assert_eq!(kind_in_index(&root, "docs/z.md").as_deref(), Some("editor"));
    assert_eq!(kind_in_index(&root, "docs/a.md"), None);
    wait_for("the retarget", || !sent_up(&view).is_empty());
    assert_eq!(sent_up(&view)[0]["path"], "docs/z.md");
    assert_eq!(rig.spawned(), 1, "the same view");
    client.settle();
    let open = client.listed("editor");
    assert_eq!(open[0].session, session);
    assert_eq!(open[0].summary.as_ref().unwrap()["path"], "docs/z.md");
}

#[test]
fn a_vanished_file_orphans_its_conversation_which_relink_links_again() {
    let rig = files_rig(Duration::from_millis(20), Duration::from_millis(50));
    let root = rig.root.path().to_owned();
    let (a, b) = (format!("{A}-notes"), format!("{B}-other"));
    conversation(&root, &a, &files::linked(&root.join("ms"), "docs/a.md"));
    std::fs::write(root.join("ms/docs/b.md"), "# B\n").unwrap();
    conversation(&root, &b, &files::linked(&root.join("ms"), "docs/b.md"));
    let client = rig.client();
    client.send(json!({"type":"microspaces"}));
    assert!(matches!(client.next(), Outbound::Microspaces { .. }));

    std::fs::remove_file(root.join("ms/docs/a.md")).unwrap();
    // the index and the conversation's about are written one after the other
    wait_for("the orphan", || {
        !index(&root).contains_key("docs/a.md")
            && matches!(
                files::about(&convos(&root), &a),
                About::File { orphaned: true, .. }
            )
    });

    // listed with its about
    client.send(json!({"type":"conversations","location":"ms"}));
    let Outbound::Conversations { items, .. } = client.next() else {
        panic!("not conversations")
    };
    let item = items.iter().find(|item| item.id == a).unwrap();
    assert!(matches!(
        item.about,
        Some(macroharness_wire::wire::ConversationAbout::Old(About::File { orphaned: true, .. }))
    ));

    // relink: an orphan, to a file of its microspace with none; never to a
    // link, nor through one
    std::os::unix::fs::symlink(root.join("ms/docs/b.md"), root.join("ms/docs/ln.md")).unwrap();
    std::os::unix::fs::symlink(root.join("ms/docs"), root.join("ms/via")).unwrap();
    let relink = |path: &str, replace: bool| {
        client.send(json!({"type":"relink","req":"r","conversation":A,"location":"ms","path":path,"replace":replace}));
        client.next()
    };
    for (path, reason, why) in [
        ("docs/none.md", RelinkReason::NotAFile, "is not a file"),
        ("docs", RelinkReason::NotAFile, "is not a file"),
        ("../x", RelinkReason::OutsideMicrospace, "is outside"),
        ("docs/ln.md", RelinkReason::OutsideMicrospace, "is outside the microspace: it is a link"),
        ("via/b.md", RelinkReason::OutsideMicrospace, "via is a link (to "),
    ] {
        let Outbound::Error {
            message,
            reason: given,
            ..
        } = relink(path, false)
        else {
            panic!("{path} taken")
        };
        assert_eq!(given, Some(reason.into()), "{path}");
        assert!(message.contains(why), "{message}");
    }
    let Outbound::Error {
        message, reason, ..
    } = relink("docs/b.md", false)
    else {
        panic!("taken without replace")
    };
    assert_eq!(reason, Some(RelinkReason::FileHasConversation.into()));
    assert!(message.contains("already has a conversation"), "{message}");
    assert_eq!(
        relink("docs/b.md", true),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: A.into(),
            location: "ms".into(),
            path: "docs/b.md".into()
        }
    );
    assert_eq!(
        index(&root),
        BTreeMap::from([("docs/b.md".into(), A.into())])
    );
    wait_for("the replaced one's orphaning", || {
        matches!(
            files::about(&convos(&root), &b),
            About::File { orphaned: true, .. }
        )
    });
    let Outbound::Error {
        message, reason, ..
    } = relink("docs/b.md", true)
    else {
        panic!("a linked one relinked")
    };
    assert_eq!(reason, Some(RelinkReason::AlreadyAFileConversation.into()));
    assert!(message.contains("already a file conversation"), "{message}");
}

const TAKEN: &str = "2026-11-12-101500+1100";
const FOLDER: &str = "2026-11-14-090000+1100";
const HELD: &str = "2026-11-15-120000+1100";

/// a folder conversation: `cwd` and no `about`, as MICA writes it
pub(super) fn folder_conversation(root: &Path, id: &str) {
    let dir = convos(root).join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"cwd":root.join("ms")});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
}

/// `ms` with `docs/taken.md` (a file conversation's), `docs/other.md` (no
/// conversation's), and the folder conversation `FOLDER`
fn adopt_rig() -> (Rig, String) {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    for name in ["taken", "other"] {
        std::fs::write(root.join(format!("ms/docs/{name}.md")), "# T\n").unwrap();
    }
    conversation(
        &root,
        &format!("{TAKEN}-taken"),
        &files::linked(&root.join("ms"), "docs/taken.md"),
    );
    let folder = format!("{FOLDER}-folder");
    folder_conversation(&root, &folder);
    (rig, folder)
}

/// every conversation's `meta.json`, and the index, as they are on disk
fn on_disk(root: &Path) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let metas = std::fs::read_dir(convos(root))
        .unwrap()
        .filter_map(|entry| {
            let dir = entry.unwrap().path();
            let meta = std::fs::read_to_string(dir.join("meta.json")).ok()?;
            Some((dir.file_name()?.to_string_lossy().into_owned(), meta))
        })
        .collect();
    (metas, index(root))
}

pub(super) fn relink_line(conversation: &str, path: &str, replace: bool) -> Value {
    json!({"type":"relink","req":"r","conversation":conversation,"location":"ms","path":path,"replace":replace})
}

#[test]
fn a_folder_conversation_relink_is_refused_with_its_reason_and_changes_nothing() {
    let (rig, _) = adopt_rig();
    let root = rig.root.path().to_owned();
    let held = format!("{HELD}-held");
    folder_conversation(&root, &held);
    let _lock = hold(&convos(&root).join(&held));
    std::fs::write(root.join("ms/docs/elsewhere.md"), "# E\n").unwrap();
    let client = rig.client();
    let before = on_disk(&root);
    let spawned = rig.spawned();

    for (conversation, path, replace, reason, message) in [
        (
            FOLDER,
            "docs/taken.md",
            false,
            RelinkReason::FileHasConversation,
            format!(
                "docs/taken.md already has a conversation ({TAKEN}); open that session instead"
            ),
        ),
        (
            FOLDER,
            "docs/taken.md",
            true,
            RelinkReason::ReplaceNotForFolder,
            "a folder conversation is never relinked over another: replace does not apply".into(),
        ),
        (
            FOLDER,
            "../outside.md",
            false,
            RelinkReason::OutsideMicrospace,
            "../outside.md is outside the microspace".into(),
        ),
        (
            FOLDER,
            "docs/none.md",
            false,
            RelinkReason::NotAFile,
            "docs/none.md is not a file".into(),
        ),
        (
            HELD,
            "docs/elsewhere.md",
            false,
            RelinkReason::HeldElsewhere,
            format!("{HELD} is held by a session this harness does not run"),
        ),
        (
            TAKEN,
            "docs/other.md",
            false,
            RelinkReason::AlreadyAFileConversation,
            format!("{TAKEN} is already a file conversation"),
        ),
        (
            "2030-01-01-000000+1100",
            "docs/other.md",
            false,
            RelinkReason::NotFound,
            "no conversation 2030-01-01-000000+1100 in this microspace".into(),
        ),
    ] {
        client.send(relink_line(conversation, path, replace));
        assert_eq!(
            client.next(),
            Outbound::refused(Some("r".into()), reason, message),
            "{conversation} {path}"
        );
        assert_eq!(on_disk(&root), before, "{conversation} {path}");
    }
    assert_eq!(rig.spawned(), spawned, "no session opened");
}

#[test]
fn an_idle_folder_conversation_is_linked_at_once_keeping_its_cwd() {
    let (rig, folder) = adopt_rig();
    let root = rig.root.path().to_owned();
    let client = rig.client();
    let spawned = rig.spawned();

    client.send(relink_line(FOLDER, "docs/other.md", false));
    assert_eq!(
        client.next(),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: FOLDER.into(),
            location: "ms".into(),
            path: "docs/other.md".into()
        }
    );
    assert!(matches!(
        files::about(&convos(&root), &folder),
        About::File { ref path, orphaned: false, .. } if path == "docs/other.md"
    ));
    let meta = std::fs::read_to_string(convos(&root).join(&folder).join("meta.json")).unwrap();
    let meta: Value = serde_json::from_str(&meta).unwrap();
    assert_eq!(meta["cwd"], json!(root.join("ms")), "{meta}");
    assert_eq!(
        index(&root),
        BTreeMap::from([
            ("docs/taken.md".into(), TAKEN.into()),
            ("docs/other.md".into(), FOLDER.into()),
        ])
    );
    assert_eq!(rig.spawned(), spawned, "nobody ran it: no session opens");

    // now it is a file conversation: relinked again, it is refused
    client.send(relink_line(FOLDER, "docs/a.md", false));
    let Outbound::Error { reason, .. } = client.next() else {
        panic!("relinked twice")
    };
    assert_eq!(reason, Some(RelinkReason::AlreadyAFileConversation.into()));
}

#[test]
fn a_live_folder_session_is_stopped_then_linked_and_restarted_in_place() {
    let (rig, folder) = adopt_rig();
    let root = rig.root.path().to_owned();
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":folder,"stamp":FOLDER}));
    a.event();

    a.send(relink_line(FOLDER, "docs/other.md", false));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    assert!(mica.closed());
    // MICA still holds the conversation: nothing is written yet
    a.quiet();
    assert!(matches!(
        files::about(&convos(&root), &folder),
        About::Folder
    ));
    assert!(!index(&root).contains_key("docs/other.md"));

    mica.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(
        a.next(),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: FOLDER.into(),
            location: "ms".into(),
            path: "docs/other.md".into()
        }
    );
    assert!(matches!(
        files::about(&convos(&root), &folder),
        About::File { ref path, .. } if path == "docs/other.md"
    ));
    assert_eq!(index(&root)["docs/other.md"], FOLDER);

    // the agent restarts in place, on its conversation: no view opens
    let Outbound::Started { kind, .. } = a.next() else {
        panic!("not restarted")
    };
    assert_eq!(kind, "agent");
    let Outbound::SessionStarted { summary, .. } = a.next() else {
        panic!("not announced")
    };
    assert_eq!(summary.expect("a summary")["conversation"], FOLDER);
    assert_eq!(rig.spawned(), 2, "the folder agent, then the same agent again");
    let args = &rig.fake(1).launch.args;
    assert_eq!(args.last().map(String::as_str), Some(FOLDER), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--file"), "{args:?}");
}

#[test]
fn a_file_that_vanishes_while_the_session_stops_is_refused_saying_so() {
    let (rig, folder) = adopt_rig();
    let root = rig.root.path().to_owned();
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":folder,"stamp":FOLDER}));
    a.event();

    a.send(relink_line(FOLDER, "docs/other.md", false));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    std::fs::remove_file(root.join("ms/docs/other.md")).unwrap();
    mica.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    let Outbound::Error {
        req,
        message,
        reason,
        ..
    } = a.next()
    else {
        panic!("not refused")
    };
    assert_eq!(req.as_deref(), Some("r"));
    assert_eq!(reason, Some(RelinkReason::NotAFile.into()));
    assert!(
        message.starts_with("docs/other.md is not a file now"),
        "{message}"
    );
    assert!(
        message.ends_with("the folder session was stopped, so reopen it from its row"),
        "{message}"
    );
    assert!(matches!(
        files::about(&convos(&root), &folder),
        About::Folder
    ));
    assert!(!index(&root).contains_key("docs/other.md"));
}

#[test]
fn a_git_stash_and_back_keeps_the_link() {
    let rig = files_rig(Duration::from_millis(20), Duration::from_millis(600));
    let root = rig.root.path().to_owned();
    let id = format!("{A}-notes");
    conversation(&root, &id, &files::linked(&root.join("ms"), "docs/a.md"));
    let client = rig.client();
    client.send(json!({"type":"microspaces"}));
    assert!(matches!(client.next(), Outbound::Microspaces { .. }));

    std::fs::remove_file(root.join("ms/docs/a.md")).unwrap();
    thread::sleep(Duration::from_millis(150));
    std::fs::write(root.join("ms/docs/a.md"), "# A again\n").unwrap();
    let back = FileId::of(&root.join("ms/docs/a.md"));
    wait_for(
        "the new identity",
        || matches!(files::about(&convos(&root), &id), About::File { file_id, .. } if file_id.as_ref().zip(back.as_ref()).is_some_and(|(a, b)| a.same_file(b))),
    );
    thread::sleep(Duration::from_millis(800));
    assert_eq!(
        index(&root),
        BTreeMap::from([("docs/a.md".into(), A.into())])
    );
    assert!(matches!(
        files::about(&convos(&root), &id),
        About::File {
            orphaned: false,
            ..
        }
    ));
}

#[test]
fn a_mica_re_executing_itself_gets_no_view_frames_and_its_new_hello_asks_for_a_refresh() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (session, mica) = attached_agent(&rig, &client);
    let (_editor, view) = rig.edit(&client, "docs/a.md");
    wait_for("the first refresh", || {
        sent_of(&view, "editor-refresh").len() == 1
    });
    // before the restart, the editor's answers are the agent's
    view.says(saved());
    wait_for("the answer", || sent_of(&mica, "view-event").len() == 1);
    client.settle();

    // /restart goes to MICA; from there nothing more does
    client.input(
        &session,
        json!({"type":"line","text":"/restart for a test"}),
    );
    wait_for("the restart line", || {
        sent_up(&mica)
            .iter()
            .any(|line| line["text"] == "/restart for a test")
    });
    let before = mica.received_all().len();
    view.says(saved());
    client.settle();
    let late = rig.client();
    late.attach(&session);
    late.settle();
    client.quiet();
    assert_eq!(
        mica.received_all().len(),
        before,
        "nothing goes to MICA in the exec window: {:?}",
        mica.received_all()
    );

    // the new hello: delivered as it is; the editor is asked for a refresh
    // for the new process, and the old one's frame stays dropped
    mica.says(
        json!({"type":"hello","protocol":2,"version":"1.98.1","features":["replay-requests"]}),
    );
    assert_eq!(client.event()["type"], "hello");
    wait_for("the second refresh", || {
        sent_of(&view, "editor-refresh").len() == 2
    });
    // and the new process is told the open editors afresh
    wait_for("the editors again", || sent_of(&mica, "editors").len() == 2);
    let editors = json!({"type":"editors","paths":["docs/a.md"]});
    assert_eq!(sent_of(&mica, "editors"), [editors.clone(), editors]);
    mica.says(prompt());
    assert_eq!(client.event(), prompt());
    client.settle();
    assert_eq!(sent_of(&mica, "view-event").len(), 1, "the dropped frame");
    assert!(!mica.closed());
    assert_eq!(rig.spawned(), 2, "no new agent");
}

#[test]
fn two_agents_on_one_file_both_hear_its_editor() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_first, first) = attached_agent(&rig, &client);
    // a second package whose file is `docs/a.md` too
    let second = file_package(rig.root.path(), "docs/second.agent-test", B);
    let agent = json!({"format":"fx-agent","version":1,"stamp":B,"about":"a.md"});
    std::fs::write(second.join("agent.json"), agent.to_string()).unwrap();
    let (_second, other) = rig.start(&client);
    other.says(json!({"type":"conversation-changed","id":"second","stamp":B}));
    client.event();
    let (_editor, view) = rig.edit(&client, "docs/a.md");
    client.settle();

    view.says(saved());
    // the conversation's answer, its tag gone, to each agent on the file
    let mut heard = saved();
    heard.as_object_mut().unwrap().remove("tag");
    for mica in [&first, &other] {
        wait_for("the frame", || {
            sent_of(mica, "view-event")
                .iter()
                .any(|line| line["payload"] == heard)
        });
    }
}

#[test]
fn an_attached_agent_is_told_when_its_files_editor_closes() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let client = rig.client();
    let (_agent, mica) = attached_agent(&rig, &client);
    let (editor, view) = rig.edit(&client, "docs/a.md");
    wait_for("told it opened", || !sent_of(&mica, "editors").is_empty());
    assert_eq!(
        sent_of(&mica, "editors"),
        [json!({"type":"editors","paths":["docs/a.md"]})]
    );

    client.send(json!({"type":"stop","session":editor}));
    loop {
        if client.next() == ending(&editor, EndReason::Stopped) {
            break;
        }
    }
    assert!(view.closed());
    wait_for("told it closed", || sent_of(&mica, "editors").len() == 2);
    assert_eq!(
        sent_of(&mica, "editors")[1],
        json!({"type":"editors","paths":[]})
    );
    assert!(!mica.closed(), "the agent stays");
}

#[test]
fn a_file_sessions_shells_start_in_the_files_directory() {
    use crate::hub::files::file_cwd;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs/design")).unwrap();
    assert_eq!(file_cwd(dir.path(), "docs/design/a.md"), "docs/design");
    assert_eq!(file_cwd(dir.path(), "docs/a.md"), "docs");
    // at the root, and where the directory is gone: the root
    assert_eq!(file_cwd(dir.path(), "a.md"), ".");
    assert_eq!(file_cwd(dir.path(), "gone/a.md"), ".");
}

/// a file agent's package at `rel` (`<file>.agent`) in `ms`, as MICA writes it
pub(super) fn file_package(root: &Path, rel: &str, stamp: &str) -> PathBuf {
    let package = root.join("ms").join(rel);
    let file = rel.rsplit('/').next().unwrap().trim_end_matches(".agent-test");
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":stamp,"about":file});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-13T10:00:00+11:00"});
    std::fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
    package
}

#[test]
fn a_lost_packages_relink_moves_it_beside_the_file_and_each_refusal_has_its_reason() {
    let rig = files_rig(Duration::ZERO, Duration::ZERO);
    let root = rig.root.path().to_owned();
    let lost = file_package(&root, "docs/gone.md.agent-test", A);
    file_package(&root, "docs/b.md.agent-test", B);
    std::fs::write(root.join("ms/docs/b.md"), "# B\n").unwrap();
    // a `<file>.agent` that is no agent's: still never written over
    std::fs::create_dir_all(root.join("ms/docs/c.md.agent-test")).unwrap();
    std::fs::write(root.join("ms/docs/c.md"), "# C\n").unwrap();
    std::fs::create_dir_all(root.join("ms/tmp")).unwrap();
    std::fs::write(root.join("ms/tmp/x.md"), "# X\n").unwrap();
    let client = rig.client();
    let refused = |path: &str, replace: bool, reason: RelinkReason| {
        client.send(relink_line(A, path, replace));
        let Outbound::Error {
            message,
            reason: given,
            ..
        } = client.next()
        else {
            panic!("{path} taken")
        };
        assert_eq!(given, Some(reason.into()), "{path} {message}");
        assert!(lost.join("agent.json").is_file(), "{path}: not moved");
        message
    };
    let message = refused("docs/b.md", false, RelinkReason::FileHasConversation);
    assert!(message.contains("already has a conversation"), "{message}");
    assert_eq!(
        refused("docs/b.md", true, RelinkReason::FileHasConversation),
        "docs/b.md already has an agent; open that session instead"
    );
    let message = refused("docs/c.md", false, RelinkReason::FileHasConversation);
    assert!(message.contains("docs/c.md already has an agent"), "{message}");
    refused("tmp/x.md", false, RelinkReason::NotAFile);
    let lock = hold(&lost.join("conversation"));
    assert_eq!(
        refused("docs/a.md", false, RelinkReason::HeldElsewhere),
        format!("{A} is held by a session this harness does not run")
    );
    drop(lock);

    client.send(relink_line(A, "docs/a.md", false));
    assert_eq!(
        client.next(),
        Outbound::Relinked {
            req: Some("r".into()),
            conversation: A.into(),
            location: "ms".into(),
            path: "docs/a.md".into()
        }
    );
    assert!(!lost.exists(), "the lost package is gone");
    let moved = root.join("ms/docs/a.md.agent-test/agent.json");
    let agent: Value = serde_json::from_str(&std::fs::read_to_string(moved).unwrap()).unwrap();
    assert_eq!((agent["stamp"].clone(), agent["about"].clone()), (json!(A), json!("a.md")));
    assert_eq!(index(&root).get("docs/a.md").map(String::as_str), Some(A));
}
