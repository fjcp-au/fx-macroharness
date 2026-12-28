//! Scratch notes through the hub: `scratch-note-new` makes a note in the
//! one scratch microspace's `notes/` and opens an editor on it, the
//! requester its first watcher; two at one instant are two notes; an empty
//! note is deleted once its editor has exited, a written one kept; the
//! start's sweep takes the empty notes left behind.

use std::path::Path;
use std::time::SystemTime;

use super::*;
use macroharness_spaces::scratch::NOTE_GRACE;

/// what `scratch-note-made` said: the note, its microspace, its editor
struct Made {
    path: PathBuf,
    location: String,
    id: String,
}

/// `client`'s answer to its `scratch-note-new` (`req`), skipping what every
/// client is told meanwhile; then its writer's role, as the editor's first
/// watcher
fn note_made(client: &Watcher, asked: &str) -> Made {
    let made = loop {
        match client.next() {
            Outbound::ScratchNoteMade {
                req,
                path,
                location,
                id,
            } => {
                assert_eq!(req.as_deref(), Some(asked));
                break Made {
                    path: PathBuf::from(path),
                    location,
                    id,
                };
            }
            Outbound::ScratchRefused { message, .. } => panic!("refused: {message}"),
            _ => {}
        }
    };
    loop {
        match client.next() {
            Outbound::Event { session, payload } if session == made.id => {
                assert_eq!(payload, json!({"type":"editor-role","role":"writer"}));
                break;
            }
            _ => {}
        }
    }
    made
}

/// the editor's fake process opened on the note at `path`
fn editor_of(rig: &Rig, note: &Path) -> Fake {
    let name = format!("notes/{}", note.file_name().unwrap().to_string_lossy());
    rig.spawner
        .spawned
        .lock()
        .unwrap()
        .iter()
        .find(|fake| fake.launch.args.contains(&name))
        .cloned()
        .expect("an editor on the note")
}

/// the shared scratch microspace's `notes/`, as the rig has it
fn notes_dir(scratch: &Path) -> PathBuf {
    microprotocol::scratch::notes_dir(scratch)
}

/// a note left from before, changed longer ago than the grace
fn old_note(scratch: &Path, name: &str, text: &str) -> PathBuf {
    std::fs::create_dir_all(notes_dir(scratch)).unwrap();
    let file = notes_dir(scratch).join(name);
    std::fs::write(&file, text).unwrap();
    let then = SystemTime::now() - NOTE_GRACE - Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(then)
        .unwrap();
    file
}

#[test]
fn two_requests_at_one_instant_make_two_notes_each_with_its_editor() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"scratch-note-new","req":"a"}));
    b.send(json!({"type":"scratch-note-new","req":"b"}));
    let (one, two) = (note_made(&a, "a"), note_made(&b, "b"));
    assert_ne!(one.path, two.path, "never one note for two");
    assert_ne!(one.id, two.id);
    let home = rig.scratch.path().join("scratch").canonicalize().unwrap();
    let microspace = home.join("scratch");
    for made in [&one, &two] {
        assert_eq!(made.path.parent().unwrap(), microspace.join("notes"));
        assert_eq!(made.location, microspace.display().to_string());
        assert_eq!(std::fs::read_to_string(&made.path).unwrap(), "", "empty");
        assert!(made.path.extension().is_some_and(|ext| ext == "md"));
        // the toolbox's editor, at the scratch microspace's root
        let fake = editor_of(&rig, &made.path);
        assert_eq!(fake.launch.args[0], "--open-file-editor");
        assert_eq!(fake.launch.dir, microspace);
    }
    // the scratch microspace, made on first use, with its templates
    assert!(microspace.join(".microspace/config.toml").is_file());
    assert!(microspace.join(".microspace/AGENTS.md").is_file());
    assert!(home.join(".macrospace/config.toml").is_file());
}

#[test]
fn an_empty_note_goes_once_its_editor_has_exited_and_a_written_one_stays() {
    let rig = Rig::new();
    let client = rig.client();
    client.send(json!({"type":"scratch-note-new","req":"1"}));
    let empty = note_made(&client, "1");
    client.send(json!({"type":"scratch-note-new","req":"2"}));
    let written = note_made(&client, "2");
    std::fs::write(&written.path, "# Trip\n").unwrap();
    for made in [&empty, &written] {
        client.send(json!({"type":"stop","session":made.id}));
        loop {
            if client.next() == ending(&made.id, EndReason::Stopped) {
                break;
            }
        }
        // (its last save may still come: nothing goes before it exits)
        assert!(made.path.exists());
        editor_of(&rig, &made.path).events.exited(Some(0));
    }
    wait_for("the empty note deleted", || !empty.path.exists());
    // one more round trip: the written note's exit is handled too
    client.send(json!({"type":"list","req":"l"}));
    loop {
        if matches!(client.next(), Outbound::Sessions { .. }) {
            break;
        }
    }
    assert_eq!(std::fs::read_to_string(&written.path).unwrap(), "# Trip\n");
}

#[test]
fn the_start_deletes_empty_notes_left_behind_but_no_written_or_young_one() {
    let made = std::cell::RefCell::new(Vec::new());
    let rig = Rig::with(|settings| {
        let scratch = &settings.scratch;
        microprotocol::scratch::ensure_microspace(scratch).unwrap();
        made.borrow_mut().extend([
            old_note(scratch, "2026-11-26-090000+1100.md", ""),
            old_note(scratch, "2026-11-26-090001+1100.md", " \n"),
            old_note(scratch, "2026-11-26-090002+1100.md", "kept"),
        ]);
        let young = notes_dir(scratch).join("2026-11-27-090000+1100.md");
        std::fs::write(&young, "").unwrap();
        made.borrow_mut().push(young);
    });
    let made = made.into_inner();
    wait_for("the empty notes deleted", || {
        !made[0].exists() && !made[1].exists()
    });
    assert!(made[2].exists(), "written");
    assert!(made[3].exists(), "young: another harness's, being made");
    drop(rig);
}

#[test]
fn a_note_whose_editor_fails_to_start_is_removed_and_refused() {
    let rig = Rig::new();
    let client = rig.client();
    rig.spawner.fail.store(true, Ordering::SeqCst);
    client.send(json!({"type":"scratch-note-new","req":"f"}));
    let (req, reason, message) = loop {
        match client.next() {
            Outbound::ScratchRefused {
                req,
                reason,
                message,
            } => break (req, reason, message),
            Outbound::ScratchNoteMade { .. } => panic!("made"),
            _ => {}
        }
    };
    assert_eq!(req.as_deref(), Some("f"));
    assert_eq!(reason, microprotocol::scratch::Refusal::Failed);
    assert!(message.contains("editor didn't start"), "{message}");
    let notes = notes_dir(&rig.scratch.path().join("scratch"));
    assert_eq!(std::fs::read_dir(notes).unwrap().count(), 0, "no note left");
}

#[test]
fn an_empty_note_another_session_has_open_stays_when_its_editor_goes() {
    let rig = Rig::new();
    let client = rig.client();
    client.send(json!({"type":"scratch-note-new","req":"n"}));
    let made = note_made(&client, "n");
    let path = format!("notes/{}", made.path.file_name().unwrap().to_string_lossy());
    client.send(json!({"type":"start","req":"v","kind":"viewer","location":made.location,"payload":{"path":path}}));
    loop {
        match client.next() {
            Outbound::Started { req, .. } if req.as_deref() == Some("v") => break,
            Outbound::Error { message, .. } => panic!("no viewer: {message}"),
            _ => {}
        }
    }
    client.send(json!({"type":"stop","session":made.id}));
    loop {
        if client.next() == ending(&made.id, EndReason::Stopped) {
            break;
        }
    }
    editor_of(&rig, &made.path).events.exited(Some(0));
    loop {
        if matches!(client.next(), Outbound::SessionEnded { session, .. } if session == made.id) {
            break;
        }
    }
    // one more round trip, so the exit is surely handled
    client.send(json!({"type":"list","req":"l"}));
    loop {
        if matches!(client.next(), Outbound::Sessions { .. }) {
            break;
        }
    }
    assert!(made.path.exists(), "the viewer has it open");
}
