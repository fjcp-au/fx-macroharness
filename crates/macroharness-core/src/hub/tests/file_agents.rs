//! Mail to a file's conversation: it starts a plain agent session on that
//! conversation, as any agent's mail does, and opens no view; an editor open
//! on the file runs no agent and takes no mail; an orphan's mail goes to the
//! recipient, which may itself be a file's conversation.

use super::files::conversation;
use super::*;
use macroharness_prompts::mail::{INSTRUCTION, PROMPT};
use macroharness_spaces::files;
use microprotocol::file_session::About;

/// a file's conversation, and the file it is about
const ID: &str = "2026-11-13-100000+1100-notes";
const TABS: &str = "2026-11-05-100000+1100-tabs";

fn rig() -> Rig {
    let rig = Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        // no gathering window and short backoffs
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.backoff = vec![Duration::from_millis(300), Duration::from_millis(600)];
    });
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    rig
}

/// `ID`, the conversation of `path`, on disk and in the index
fn linked(rig: &Rig, path: &str) {
    let root = rig.root.path();
    conversation(root, ID, &files::linked(&root.join("ms"), path));
}

/// the mover reports `ms`'s inbox: each message's id and `to-conversation`
fn report(rig: &Rig, mover: &Fake, messages: &[(&str, Option<&str>)], recipient: Option<&str>) {
    rig.write_inbox(messages.iter().map(|(id, _)| *id));
    let messages: Vec<Value> = messages
        .iter()
        .map(|(id, to)| match to {
            Some(to) => json!({"id":id,"to_conversation":to}),
            None => json!({"id":id}),
        })
        .collect();
    let mut inbox = json!({"path":rig.root.path().join("ms").display().to_string(),"address":"ms","state":"ok",
        "waiting":0,"held":0,"inbox":messages.len(),"inbox_messages":messages});
    if let Some(recipient) = recipient {
        inbox["recipient"] = json!(recipient);
        inbox["nominated"] = json!(true);
    }
    mover.says(json!({"type":"microboxes","microboxes":[inbox]}));
}

/// how many `check your macromail` lines the fake MICA got
fn prompts(fake: &Fake) -> usize {
    fake.received()
        .iter()
        .filter(|line| line.contains(PROMPT))
        .count()
}

/// the nudge, as the agent is sent it: not typed, so `origin` says
fn nudge(text: &str) -> String {
    json!({"type":"line","text":format!("{PROMPT}: {text}{INSTRUCTION}"),"origin":"mail"})
        .to_string()
}

/// the open sessions of `kind`, as `list` gives them, past any other line
pub(super) fn open_sessions(a: &Watcher, kind: &str) -> Vec<macroharness_wire::wire::SessionInfo> {
    a.send(json!({"type":"list"}));
    loop {
        if let Outbound::Sessions { sessions, .. } = a.next() {
            return sessions
                .into_iter()
                .filter(|info| info.kind == kind)
                .collect();
        }
    }
}

/// the fake of the agent the hub started on `ID`, once it has: a plain
/// resume of the conversation, with no file or view
fn agent_on_id(rig: &Rig) -> Fake {
    let on_id = |fake: &Fake| fake.launch.args == [ID];
    wait_for("the conversation's agent", || {
        rig.spawner.spawned.lock().unwrap().iter().any(on_id)
    });
    let fakes = rig.spawner.spawned.lock().unwrap().clone();
    fakes.into_iter().find(on_id).unwrap()
}

#[test]
fn mail_for_a_files_conversation_starts_a_plain_agent_and_opens_no_view() {
    let rig = rig();
    linked(&rig, "docs/a.md");
    let a = rig.client();
    let mover = rig.mover(&a);

    report(&rig, &mover, &[("m1.md", Some(ID))], None);
    let mica = agent_on_id(&rig);
    // the nudge at its first prompt
    assert_eq!(prompts(&mica), 0);
    mica.says(prompt());
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(mica.received().last().unwrap(), &nudge("1 new [m1]"));
    // mid-turn: new mail waits for the prompt, and the old is not repeated
    report(
        &rig,
        &mover,
        &[("m1.md", Some(ID)), ("m2.md", Some(ID))],
        None,
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(prompts(&mica), 1);
    mica.says(prompt());
    wait_for("the second nudge", || prompts(&mica) == 2);
    assert_eq!(rig.spawned(), 2, "the mover and the agent: no view");
    assert!(open_sessions(&a, "editor").is_empty());
    assert!(open_sessions(&a, "viewer").is_empty());
}

#[test]
fn an_editor_open_on_the_file_takes_no_mail_its_agent_session_does() {
    let rig = rig();
    linked(&rig, "docs/a.md");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, view) = rig.edit(&a, "docs/a.md");
    assert_eq!(rig.spawned(), 2, "no agent yet");

    report(&rig, &mover, &[("m1.md", Some(ID))], None);
    let mica = agent_on_id(&rig);
    mica.says(prompt());
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(prompts(&view), 0, "the editor is no agent");
    assert_eq!(rig.spawned(), 3, "the mover, the editor and the agent");
}

#[test]
fn a_start_for_mail_that_failed_is_tried_again_at_the_first_stale_step() {
    // as any agent's: the watchdog raises it; a ladder long enough to tell
    // one step from two
    let rig = Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.stale = vec![Duration::from_secs(1), Duration::from_secs(4)];
    });
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    linked(&rig, "docs/a.md");
    let a = rig.client();
    let mover = rig.mover(&a);

    // the start fails; nothing new comes, only the clock
    rig.spawner.fail.store(true, Ordering::SeqCst);
    let failed = Instant::now();
    report(&rig, &mover, &[("m1.md", Some(ID))], None);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.spawned(), 1, "the start failed");
    rig.spawner.fail.store(false, Ordering::SeqCst);

    let mica = agent_on_id(&rig);
    let took = failed.elapsed();
    // the first step is at 1s, the second at 4s: the bound between leaves
    // room for a loaded laptop
    assert!(
        (Duration::from_secs(1)..Duration::from_millis(3500)).contains(&took),
        "one step, not two: {took:?}"
    );
    // the nudge, new to the agent the retry started
    mica.says(prompt());
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(mica.received().last().unwrap(), &nudge("1 new [m1]"));
}

#[test]
fn an_orphans_mail_goes_to_the_recipient() {
    let rig = rig();
    let orphan: About =
        serde_json::from_value(json!({"kind":"file","path":"docs/a.md","orphaned":true})).unwrap();
    conversation(rig.root.path(), ID, &orphan);
    rig.conversation_of_tabs();
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, tabs) = rig.start(&a);
    tabs.says(json!({"type":"conversation-changed","id":"tabs","stamp":&TABS[..22]}));
    tabs.says(prompt());

    report(&rig, &mover, &[("m1.md", Some(ID))], Some(TABS));
    wait_for("the recipient's nudge", || prompts(&tabs) == 1);
    assert_eq!(rig.spawned(), 2, "the mover, the recipient: no other");
}

/// maha-13: a lost agent (its file gone) is mailed by its stamp, as any
/// agent is, and started for it; mail to a stamp that no longer resolves
/// goes to the recipient
#[test]
fn a_lost_agents_mail_reaches_it_and_an_unknown_ones_the_recipient() {
    let rig = rig();
    let lost = "2026-11-27-100000+1100";
    let package = rig.root.path().join("ms/docs/gone.md.agent-test");
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":lost,"name":"gone","about":"gone.md"});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    rig.conversation_of_tabs();
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, tabs) = rig.start(&a);
    tabs.says(json!({"type":"conversation-changed","id":"tabs","stamp":&TABS[..22]}));
    tabs.says(prompt());

    let unknown = "2026-11-28-100000+1100";
    report(&rig, &mover, &[("m1.md", Some(lost)), ("m2.md", Some(unknown))], Some(TABS));
    wait_for("the lost agent started", || rig.spawned() == 3);
    let args = rig.fake(2).launch.args.join(" ");
    assert!(args.contains("gone.md"), "started on {args}");
    wait_for("the recipient's nudge", || prompts(&tabs) == 1);
    let nudged = tabs.received().last().unwrap().clone();
    assert!(nudged.contains("m2") && !nudged.contains("m1"), "{nudged}");
}

#[test]
fn the_recipient_may_be_a_files_conversation() {
    let rig = rig();
    linked(&rig, "docs/a.md");
    let a = rig.client();
    let mover = rig.mover(&a);
    // mail for no one in particular goes to the recipient
    report(&rig, &mover, &[("m1.md", None)], Some(ID));
    let mica = agent_on_id(&rig);
    mica.says(prompt());
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(mica.received().last().unwrap(), &nudge("1 new [m1]"));
}

impl Rig {
    /// the folder conversation `TABS` in `ms`
    fn conversation_of_tabs(&self) {
        let dir = self.root.path().join("ms/.microspace/convos").join(TABS);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            json!({"format":"mica-conversation-meta","version":2,
                "last-active":"2026-11-05T10:00:00+11:00"})
            .to_string(),
        )
        .unwrap();
    }
}
