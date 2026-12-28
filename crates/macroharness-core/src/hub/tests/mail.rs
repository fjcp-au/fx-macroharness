//! Mail prompting through the hub: a fake mover's reports, fake MICAs, and
//! conversations on disk in the rig's microspace `ms`.

use super::starting::held;
use super::*;
use macroharness_prompts::mail::{INSTRUCTION, INSTRUCTION_CARRIED, PROMPT};
use macroharness_wire::wire::{ConversationInfo, MailReason, MicrospaceInfo};
use microprotocol::agents::AgentStatus;
use microprotocol::pacing::{Policy, Speed};
use microprotocol_util::clock::LocalTime;

const TABS: &str = "2026-11-05-100000+1100-tabs";
const OLDER: &str = "2026-11-01-100000+1100";

fn mail_rig() -> Rig {
    Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        // no gathering window and short backoffs, unless a test says otherwise
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.backoff = vec![Duration::from_millis(300), Duration::from_millis(600)];
    })
}

/// MICA shows the agent's call of its toolbox running `command`, then its
/// ok result: only a read whose result is ok counts (000032)
pub(super) fn ran(mica: &Fake, command: &str) {
    called(mica, "run-shell", json!({"command":command}), true);
}

/// MICA shows the agent's call of `tool`, then its result
pub(super) fn called(mica: &Fake, tool: &str, arguments: Value, ok: bool) {
    let call = began(mica, tool, arguments);
    tool_ended(mica, tool, &call, ok);
}

/// MICA shows the agent's call of `tool` beginning: its `call` id
pub(super) fn began(mica: &Fake, tool: &str, arguments: Value) -> String {
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let call = format!(
        "toolu_{}",
        CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    mica.says(json!({"type":"tool-banner","tool":tool,"arguments":arguments,"call":call}));
    call
}

/// MICA shows the result of the call `call` of `tool` (not `ended`, the
/// session's end, which a test here uses too)
pub(super) fn tool_ended(mica: &Fake, tool: &str, call: &str, ok: bool) {
    mica.says(json!({"type":"tool-result","tool":tool,"ok":ok,"summary":"","call":call}));
}

impl Rig {
    fn ms(&self) -> PathBuf {
        self.root.path().join("ms")
    }

    /// a conversation on disk in `ms`, last active at `when`
    fn conversation(&self, id: &str, when: &str) -> PathBuf {
        let dir = self.ms().join(".microspace/convos").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            json!({"format":"mica-conversation-meta","version":2,"last-active":when}).to_string(),
        )
        .unwrap();
        dir
    }

    /// the mover, started by a client of its own (so `others`' lines carry
    /// none of its events); returns its fake
    pub(super) fn mover(&self, others: &Watcher) -> Fake {
        let client = self.client();
        client.send(json!({"type":"start","kind":"mover","location":"."}));
        assert!(matches!(client.next(), Outbound::Started { .. }));
        assert!(matches!(others.next(), Outbound::SessionStarted { .. }));
        self.spawner.spawned.lock().unwrap().last().unwrap().clone()
    }

    /// the mover reports `ms`'s inbox: each message's id and `to-conversation`
    pub(super) fn report(&self, mover: &Fake, messages: &[(&str, Option<&str>)], recipient: Option<&str>) {
        self.report_with(mover, messages, recipient, false);
    }

    /// as `report`, saying whether the human nominated the recipient
    fn report_with(
        &self,
        mover: &Fake,
        messages: &[(&str, Option<&str>)],
        recipient: Option<&str>,
        nominated: bool,
    ) {
        self.write_inbox(messages.iter().map(|(id, _)| *id));
        let messages: Vec<Value> = messages
            .iter()
            .map(|(id, to)| match to {
                Some(to) => json!({"id":id,"to_conversation":to}),
                None => json!({"id":id}),
            })
            .collect();
        let mut inbox = json!({"path":self.ms().display().to_string(),"address":"ms","state":"ok",
            "waiting":0,"held":0,"inbox":messages.len(),"inbox_messages":messages});
        if let Some(recipient) = recipient {
            inbox["recipient"] = json!(recipient);
            inbox["nominated"] = json!(nominated);
        }
        mover.says(json!({"type":"microboxes","microboxes":[inbox]}));
    }

    /// the files of messages the mover reports: the hub drops an id whose
    /// file is gone from the inbox (053319)
    pub(super) fn write_inbox<'a>(&self, ids: impl Iterator<Item = &'a str>) {
        let dir = self.ms().join(".microspace/mail/inbox");
        std::fs::create_dir_all(&dir).unwrap();
        for id in ids {
            let name = if id.ends_with(".md") { id.to_owned() } else { format!("{id}.md") };
            // a test's own file (a size it chose) is kept
            let path = dir.join(name);
            if !path.exists() {
                std::fs::write(path, "---\nsubject: x\n---\n").unwrap();
            }
        }
    }

    pub(super) fn spawned(&self) -> usize {
        self.spawner.spawned.lock().unwrap().len()
    }
}

impl Watcher {
    /// the next line that `wanted` picks, past any other
    pub(super) fn until(&self, wanted: impl Fn(&Outbound) -> bool) -> Outbound {
        loop {
            let line = self.line();
            if wanted(&line) {
                return line;
            }
        }
    }
}

/// what MICA says when its conversation is `id`
fn changed(id: &str) -> Value {
    let stamp = &id[..22];
    let short = id.get(23..).unwrap_or(&id[11..17]);
    json!({"type":"conversation-changed","id":short,"stamp":stamp})
}

/// how many `check your macromail` lines the fake MICA got
pub(super) fn prompts(fake: &Fake) -> usize {
    fake.received()
        .iter()
        .filter(|line| line.contains(PROMPT))
        .count()
}

/// the session's summary, as `list` gives it
pub(super) fn listed(a: &Watcher, session: &str) -> Value {
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } =
        a.until(|line| matches!(line, Outbound::Sessions { .. }))
    else {
        unreachable!()
    };
    let info = sessions.into_iter().find(|info| info.session == session);
    info.and_then(|info| info.summary).unwrap_or_default()
}

fn waiting(conversation: Option<&str>, count: usize, reason: MailReason) -> Outbound {
    Outbound::MailWaiting {
        microspace: "ms".into(),
        conversation: conversation.map(str::to_owned),
        count,
        reason,
    }
}

#[test]
fn mail_starts_a_session_on_the_newest_conversation_and_prompts_it_at_its_prompt() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);

    rig.report(&mover, &[("m1.md", None)], None);
    let Outbound::SessionStarted {
        session, location, ..
    } = a.until(|line| matches!(line, Outbound::SessionStarted { .. }))
    else {
        unreachable!()
    };
    assert_eq!(location, "ms");
    let mica = rig.fake(1);
    assert_eq!(mica.launch.args, [TABS]);
    // nothing goes before its prompt
    a.quiet();
    assert_eq!(prompts(&mica), 0);
    mica.says(changed(TABS));
    mica.says(prompt());
    wait_for("the prompt", || prompts(&mica) == 1);
    assert_eq!(
        mica.received(),
        // the harness's own nudge: MICA records it as not typed
        [
            json!({"type":"line","text":format!("{PROMPT}: 1 new [m1]{INSTRUCTION}"),"origin":"mail"})
                .to_string()
        ]
    );

    // its summary counts the mail; the same mail again prompts nothing
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    let listed = sessions
        .iter()
        .find(|info| info.session == session)
        .unwrap();
    assert_eq!(listed.summary.as_ref().unwrap()["mail"], json!(1));
    rig.report(&mover, &[("m1.md", None)], None);
    ran(&mica, "fx-macromail read -m m1");
    mica.says(prompt());
    a.quiet();
    assert_eq!(prompts(&mica), 1);

    // new mail while the old still waits: prompted again
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    wait_for("the second prompt", || prompts(&mica) == 2);
    // a session mail started never moves the recipient
    assert!(rig.recipients.set().is_empty());
    assert_eq!(rig.spawned(), 2, "no second session");
}

#[test]
fn mid_turn_the_prompt_waits_for_the_prompt_gate_and_is_dropped_if_the_mail_has_gone() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    a.event();

    rig.report(&mover, &[("m1.md", None)], None);
    a.quiet();
    assert_eq!(prompts(&mica), 0, "mid-turn: held");
    mica.says(prompt());
    assert_eq!(a.event()["type"], "prompt");
    // the watcher sees its prompt answered, as for any submission
    assert_eq!(
        a.next(),
        Outbound::GateResolved {
            session: session.clone(),
            gate: "prompt".into()
        }
    );
    assert_eq!(prompts(&mica), 1);

    // more mail mid-turn, gone by the prompt: nothing is sent
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    rig.report(&mover, &[], None);
    mica.says(prompt());
    a.event();
    a.quiet();
    assert_eq!(prompts(&mica), 1);
    assert_eq!(rig.spawned(), 2, "the watcher's session took it");
}

#[test]
fn the_queued_prompt_shows_until_it_goes_and_mail_left_behind_never_prompts_again() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    let text = format!("{PROMPT}: 1 new [m1]{INSTRUCTION}");
    let entry = |id: &str| json!([{"id":id,"source":"mail","text":text}]);

    // mid-turn: queued, and shown
    rig.report(&mover, &[("m1.md", None)], None);
    let summary = listed(&a, &session);
    assert_eq!(summary["queued"], entry("q1"));
    assert_eq!(summary["mail"], json!(1));
    // the mail gone: withdrawn; back: queued afresh
    rig.report(&mover, &[], None);
    assert!(listed(&a, &session).get("queued").is_none());
    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(listed(&a, &session)["queued"], entry("q2"));

    // the prompt takes it, once
    mica.says(prompt());
    wait_for("the prompt", || prompts(&mica) == 1);
    assert!(listed(&a, &session).get("queued").is_none());

    // the agent leaves m1 in its inbox: idle again, reported again, quiet
    mica.says(json!({"type":"title","activity":"working"}));
    ran(&mica, "fx-macromail read -m m1");
    rig.report(&mover, &[("m1.md", None)], None);
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    assert!(listed(&a, &session).get("queued").is_none());
    assert_eq!(prompts(&mica), 1);
    // until something new arrives
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    wait_for("the second prompt", || prompts(&mica) == 2);
}

#[test]
fn a_watchers_queued_lines_go_before_mail_and_mails_entry_is_its_own() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    rig.report(&mover, &[("m1.md", None)], Some(TABS));
    let switch = format!("/switch-convo {OLDER}");
    a.send(json!({"type":"queue","session":session,"text":switch}));
    let Outbound::Queued { id, .. } = a.until(|line| matches!(line, Outbound::Queued { .. }))
    else {
        unreachable!()
    };
    assert_eq!(id, "q2", "mail's is q1");
    let summary = listed(&a, &session);
    let sources: Vec<&str> = summary["queued"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["source"].as_str().unwrap())
        .collect();
    assert_eq!(sources, ["watcher", "mail"]);

    // mail's entry is mail's to withdraw
    a.send(json!({"type":"unqueue","session":session,"id":"q1"}));
    let Outbound::Error { message, .. } = a.until(|line| matches!(line, Outbound::Error { .. }))
    else {
        unreachable!()
    };
    assert!(message.contains("mail's"), "{message}");

    // the watcher's slash command first; the recipient follows its switch
    mica.says(prompt());
    wait_for("the switch", || mica.received().len() == 1);
    assert_eq!(
        mica.received(),
        [json!({"type":"line","text":switch}).to_string()]
    );
    let before = rig.recipients.set().len();
    mica.says(changed(OLDER));
    wait_for("the recipient", || rig.recipients.set().len() > before);
    assert_eq!(rig.recipients.set().last().unwrap().1, OLDER);
    // its old conversation's mail is taken from it, and no agent started
    // for it; the mover reports the moved recipient, and the mail follows
    rig.report(&mover, &[("m1.md", None)], Some(OLDER));
    // then mail's, at the next prompt
    mica.says(prompt());
    wait_for("the mail prompt", || prompts(&mica) == 1);
    assert_eq!(rig.spawned(), 2, "no session started on the old conversation");
}

#[test]
fn in_a_session_mail_started_only_a_watchers_line_moves_the_recipient() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", None)], None);
    let Outbound::SessionStarted { session, .. } =
        a.until(|line| matches!(line, Outbound::SessionStarted { .. }))
    else {
        unreachable!()
    };
    let mica = rig.fake(1);

    // its start, and what follows the harness's own line, don't count
    mica.says(changed(TABS));
    mica.says(prompt());
    wait_for("the mail prompt", || prompts(&mica) == 1);
    mica.says(changed(OLDER));
    a.quiet();
    assert!(rig.recipients.set().is_empty());

    // a watcher's typed line does
    a.attach(&session);
    ran(&mica, "fx-macromail read -m m1");
    mica.says(prompt());
    a.send(json!({"type":"input","session":session,
        "payload":{"type":"line","text":format!("/switch-convo {TABS}")}}));
    mica.says(changed(TABS));
    wait_for("the recipient", || rig.recipients.set().len() == 1);
    assert_eq!(rig.recipients.set()[0].1, TABS);

    // and so does one a watcher queued
    a.send(json!({"type":"queue","session":session,"text":format!("/switch-convo {OLDER}")}));
    mica.says(prompt());
    wait_for("the queued line", || {
        mica.received()
            .last()
            .is_some_and(|line| line.contains("/switch-convo"))
            && mica.received().len() == 3
    });
    mica.says(changed(OLDER));
    wait_for("the recipient again", || rig.recipients.set().len() == 2);
    assert_eq!(rig.recipients.set()[1].1, OLDER);
}

#[test]
fn mail_follows_a_reply_to_its_conversation_over_the_newest() {
    let rig = mail_rig();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(
        &mover,
        &[("m1.md", Some("2026-11-01-100000+1100-renamed"))],
        None,
    );
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(1).launch.args, [OLDER]);

    // the recipient's mail goes to its own conversation: a second session
    rig.report(
        &mover,
        &[("m1.md", Some(OLDER)), ("m2.md", None)],
        Some(TABS),
    );
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(2).launch.args, [TABS]);
}

#[test]
fn a_microspace_with_no_conversation_gets_a_new_one_told_once() {
    let rig = mail_rig();
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", None)], None);
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    let mica = rig.fake(1);
    assert_eq!(mica.launch.args, ["-"]);
    mica.says(prompt());
    wait_for("the prompt", || prompts(&mica) == 1);

    // MICA names its new conversation: the mail now routes to it by name,
    // and the session, told already, isn't told again
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    mica.says(changed(TABS));
    ran(&mica, "fx-macromail read -m m1");
    mica.says(prompt());
    rig.report(&mover, &[("m1.md", None)], None);
    a.quiet();
    assert_eq!(prompts(&mica), 1);
    assert_eq!(rig.spawned(), 2);
}

#[test]
fn mail_for_a_conversation_held_elsewhere_is_marked_until_its_lock_goes() {
    let rig = mail_rig();
    let dir = rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let lock = hold(&dir);
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::HeldElsewhere)
    );
    assert_eq!(rig.spawned(), 1, "nothing started");
    // a client that connects now is told at once
    let b = Watcher(rig.handle.connect());
    assert!(matches!(b.line(), Outbound::Hello { .. }));
    assert_eq!(b.line(), waiting(Some(TABS), 1, MailReason::HeldElsewhere));
    // more mail: the count follows
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    assert_eq!(
        b.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 2, MailReason::HeldElsewhere)
    );

    // the other MICA lets go: the session starts, and the mark clears
    drop(lock);
    b.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(
        b.until(|line| matches!(line, Outbound::MailCleared { .. })),
        Outbound::MailCleared {
            microspace: "ms".into(),
            conversation: Some(TABS.into())
        }
    );
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

/// 100944: a phone back after a long drop (its missed lines past the log's
/// bound) may have missed a `mail-cleared`; it drops its marks on a
/// catch-up, so the harness tells it every standing one again
#[test]
fn a_client_back_with_a_catch_up_is_told_the_standing_marks_again() {
    let rig = mail_rig();
    let dir = rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let _lock = hold(&dir);
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::HeldElsewhere)
    );
    a.0.input.lose();
    a.0.input.resume();
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::HeldElsewhere)
    );
}

#[test]
fn a_stopped_conversation_is_never_started_for_mail_until_it_runs_again() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));

    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    assert_eq!(rig.spawned(), 2, "not started for it");

    // a watcher runs it again: the mail goes to that session
    let (_, again) = rig.start(&a);
    again.says(changed(TABS));
    again.says(prompt());
    wait_for("the prompt", || prompts(&again) == 1);
    assert!(matches!(
        a.until(|line| matches!(line, Outbound::MailCleared { .. })),
        Outbound::MailCleared { .. }
    ));
}

#[test]
fn mail_posted_to_a_session_that_ends_unread_is_marked() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", None)], None);
    let Outbound::SessionStarted { session, .. } =
        a.until(|line| matches!(line, Outbound::SessionStarted { .. }))
    else {
        unreachable!()
    };
    a.send(json!({"type":"stop","session":session}));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    // the mail goes: the mark clears
    rig.report(&mover, &[], None);
    assert!(matches!(
        a.until(|line| matches!(line, Outbound::MailCleared { .. })),
        Outbound::MailCleared { .. }
    ));
}

#[test]
fn mail_for_a_deleted_conversation_follows_as_for_any_gone_one() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    let tabs = rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    // the nominated recipient gets the mail
    rig.report_with(&mover, &[("m1.md", None)], Some(TABS), true);
    let Outbound::SessionStarted { session, .. } =
        a.until(|line| matches!(line, Outbound::SessionStarted { .. }))
    else {
        unreachable!()
    };
    let mica = rig.fake(1);
    assert_eq!(mica.launch.args, [TABS]);
    mica.says(changed(TABS));
    // the hub has handled it (its reroute) before the directory goes
    a.send(json!({"type":"ping","req":"handled"}));
    a.until(|line| matches!(line, Outbound::Pong { .. }));

    // MICA deletes it, then says so: no mark, and the mail goes to the
    // next conversation, never back to the deleted one
    std::fs::remove_dir_all(tabs).unwrap();
    mica.says(json!({"type":"conversation-deleted","conversation":TABS}));
    let line = a.until(|line| {
        matches!(
            line,
            Outbound::SessionStarted { .. } | Outbound::MailWaiting { .. }
        )
    });
    let Outbound::SessionStarted { session: next, .. } = line else {
        panic!("marked, not started: {line:?}")
    };
    assert_ne!(next, session);
    assert_eq!(rig.fake(2).launch.args, [OLDER]);
    a.quiet();
    assert_eq!(rig.spawned(), 3, "nothing started for the deleted one");
}

#[test]
fn mail_that_no_agent_will_take_is_marked() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.spawner.fail.store(true, Ordering::SeqCst);
    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );
}

#[test]
fn the_recipient_follows_a_watchers_conversation_and_the_mover_walks_again() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    wait_for("the recipient", || rig.recipients.set().len() == 1);
    assert_eq!(rig.recipients.set(), [(rig.ms(), TABS.to_owned())]);
    wait_for("the mover's restart", || {
        mover.received() == [json!({"type":"restart"}).to_string()]
    });

    // `/switch-convo` moves it; the same conversation again doesn't
    mica.says(changed(OLDER));
    mica.says(changed(OLDER));
    a.event();
    a.event();
    a.quiet();
    assert_eq!(
        rig.recipients.set(),
        [(rig.ms(), TABS.to_owned()), (rig.ms(), OLDER.to_owned())]
    );
    // one that is the recipient already isn't set again
    rig.report(&mover, &[], Some(TABS));
    mica.says(changed(TABS));
    a.event();
    a.quiet();
    assert_eq!(rig.recipients.set().len(), 2);
}

#[test]
fn without_a_microbox_or_with_mail_off_the_recipient_stays() {
    let rig = mail_rig();
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    a.quiet();
    assert!(rig.recipients.set().is_empty(), "no .microspace/mail/");

    let rig = Rig::new();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    rig.report(&mover, &[("m1.md", None)], None);
    a.quiet();
    assert!(rig.recipients.set().is_empty(), "mail off");
    assert_eq!(rig.spawned(), 2, "nothing started for mail");
}

#[test]
fn microspaces_carry_each_microboxs_recipient_and_a_change_tells_every_client() {
    // mail prompting off: the recipient is listed all the same
    let rig = Rig::new();
    let old = rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    let (a, b) = (rig.client(), rig.client());
    let mover = rig.mover(&a);
    b.next(); // the mover's session-started
    let item = |recipient: Option<&str>, nominated: bool| MicrospaceInfo {
        location: "ms".into(),
        name: "ms".into(),
        recipient: recipient.map(str::to_owned),
        nominated: recipient.map(|_| nominated),
        ..MicrospaceInfo::default()
    };
    let listing = |line: &Outbound| {
        matches!(
            line,
            Outbound::Microspaces { .. } | Outbound::MicrospacesChanged { .. }
        )
    };
    let told = |items| Outbound::MicrospacesChanged { items };

    // a report before any client has a list tells nobody; the list has it
    rig.report(&mover, &[], Some(OLDER));
    a.send(json!({"type":"microspaces","req":"m"}));
    assert_eq!(
        a.until(listing),
        Outbound::Microspaces {
            req: Some("m".into()),
            items: vec![item(Some(OLDER), false)]
        }
    );

    // renamed, its stamp the same: no change; nominated: every client is told
    std::fs::rename(&old, old.with_file_name(format!("{OLDER}-tabs"))).unwrap();
    rig.report(&mover, &[], Some(OLDER));
    rig.report_with(&mover, &[], Some(OLDER), true);
    let nominated = told(vec![item(Some(OLDER), true)]);
    assert_eq!(a.until(listing), nominated);
    assert_eq!(b.until(listing), nominated);

    // no recipient any more: both fields go
    rig.report(&mover, &[], None);
    assert_eq!(a.until(listing), told(vec![item(None, false)]));
    assert_eq!(b.until(listing), told(vec![item(None, false)]));
}

#[test]
fn every_automatic_move_is_a_follow() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    mica.says(changed(OLDER));
    a.event();
    wait_for("the recipient", || rig.recipients.changes().len() == 2);
    assert_eq!(
        rig.recipients.changes(),
        [
            (rig.ms(), Change::Follow, TABS.to_owned()),
            (rig.ms(), Change::Follow, OLDER.to_owned())
        ]
    );
}

#[test]
fn a_nominate_request_sets_the_recipient_and_the_mover_walks_again() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    // the stamp alone names it too
    a.send(json!({"type":"nominate","req":"n","location":"ms",
        "conversation":"2026-11-05-100000+1100"}));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::Nominated { .. })),
        Outbound::Nominated {
            req: Some("n".into()),
            location: "ms".into(),
            conversation: TABS.into()
        }
    );
    assert_eq!(
        rig.recipients.changes(),
        [(rig.ms(), Change::Nominate, TABS.to_owned())]
    );
    wait_for("the mover's restart", || {
        mover.received() == [json!({"type":"restart"}).to_string()]
    });
}

#[test]
fn a_nominate_request_is_refused_without_a_microbox_a_conversation_or_success() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    a.send(json!({"type":"nominate","location":"ms","conversation":TABS}));
    assert_eq!(a.error(), "ms has no mail (.microspace/mail/)");
    a.send(json!({"type":"nominate","location":"../x","conversation":TABS}));
    assert!(a.error().contains("outside the root"));

    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    a.send(json!({"type":"nominate","location":"ms","conversation":OLDER}));
    assert_eq!(a.error(), format!("ms has no conversation {OLDER}"));
    assert!(rig.recipients.changes().is_empty());

    rig.recipients.fail_with("fx-macromail said no");
    a.send(json!({"type":"nominate","req":"n","location":"ms","conversation":TABS}));
    match a.next() {
        Outbound::Error { req, message, .. } => {
            assert_eq!(req.as_deref(), Some("n"));
            assert_eq!(message, "fx-macromail said no");
        }
        other => panic!("not an error: {other:?}"),
    }
}

/// a mail rig with `TABS` on disk and a microbox, a client, the mover, and a
/// session on `TABS` that the client stopped (and that has gone)
fn stopped_tabs() -> (Rig, Watcher, Fake) {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));
    mica.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    (rig, a, mover)
}

/// a message from arch created long before any Stop of a test's
const BEFORE: &str = "20200101000000-arch-ms.md";
const BEFORE2: &str = "20200101000001-arch-ms.md";
/// one created long after
const AFTER: &str = "20991231235959-arch-ms.md";

/// the nudge's text holds each of `ids` (their `.md` dropped)
fn names_all(text: &str, ids: &[&str]) -> bool {
    ids.iter()
        .all(|id| text.contains(id.strip_suffix(".md").unwrap()))
}

#[test]
fn mail_after_a_stop_wakes_the_conversation_and_its_nudge_names_the_held_mail_too() {
    let (rig, a, mover) = stopped_tabs();
    // the Stop asked fx-macromail for nothing
    assert!(
        rig.recipients
            .changes()
            .iter()
            .all(|(_, change, _)| *change == Change::Follow),
        "{:?}",
        rig.recipients.changes()
    );

    // mail from before the Stop is held
    rig.report(&mover, &[(BEFORE, Some(TABS))], Some(TABS));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    assert_eq!(rig.spawned(), 2);

    // mail from after it, by name: a session starts with no watcher, and its
    // nudge names the new message and the held one
    rig.report(
        &mover,
        &[(BEFORE, Some(TABS)), (AFTER, Some(TABS))],
        Some(TABS),
    );
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.spawned(), 3);
    let woken = rig.fake(2);
    assert_eq!(woken.launch.args, [TABS]);
    woken.says(changed(TABS));
    woken.says(prompt());
    wait_for("the prompt", || prompts(&woken) == 1);
    let text = the_nudge(&woken);
    assert!(names_all(&text, &[BEFORE, AFTER]), "{text}");
}

#[test]
fn mail_held_by_a_stop_stays_held_however_it_is_reported() {
    let (rig, a, mover) = stopped_tabs();
    rig.report(&mover, &[(BEFORE, None)], Some(TABS));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    // a nomination doesn't wake it, and nor does more mail from before
    rig.report_with(&mover, &[(BEFORE, None)], Some(TABS), true);
    rig.report_with(&mover, &[(BEFORE, None), (BEFORE2, None)], Some(TABS), true);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 2, MailReason::Stopped)
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.spawned(), 2, "never started for held mail");
}

/// a mail rig with `TABS` on disk and a microbox, a client, the mover, and
/// a session on `TABS` that the client has told to Stop Now, its MICA not
/// yet exited; with `before`, mail from before the Stop was posted to it
fn stopping_tabs(before: bool) -> (Rig, Watcher, Fake, Fake, String) {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    if before {
        rig.report(&mover, &[(BEFORE, Some(TABS))], Some(TABS));
    }
    a.send(json!({"type":"stop-agent","req":"r","session":session}));
    a.until(|line| matches!(line, Outbound::AgentStopping { .. }));
    if before {
        // the mail waiting at a Stop Now waits on, marked stopped
        assert_eq!(
            a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
            waiting(Some(TABS), 1, MailReason::Stopped)
        );
    }
    (rig, a, mover, mica, session)
}

#[test]
fn mail_while_a_stopped_agent_exits_is_held_then_starts_it_again() {
    let (rig, a, mover, mica, _) = stopping_tabs(true);
    // newer mail is held for the exit, with no mark
    rig.report(
        &mover,
        &[(BEFORE, Some(TABS)), (AFTER, Some(TABS))],
        Some(TABS),
    );
    assert!(matches!(
        a.until(|line| matches!(line, Outbound::MailCleared { .. } | Outbound::MailWaiting { .. })),
        Outbound::MailCleared { .. }
    ));
    assert_eq!(rig.spawned(), 2, "not while it exits");

    // routed afresh at the end: it starts the agent again
    mica.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.spawned(), 3);
    let woken = rig.fake(2);
    assert_eq!(woken.launch.args, [TABS]);
    woken.says(changed(TABS));
    woken.says(prompt());
    wait_for("the prompt", || prompts(&woken) == 1);
    let text = the_nudge(&woken);
    assert!(names_all(&text, &[BEFORE, AFTER]), "{text}");
}

#[test]
fn mail_from_before_a_stop_now_that_comes_while_it_exits_waits_stopped() {
    let (rig, a, mover, mica, _) = stopping_tabs(false);
    rig.report(&mover, &[(BEFORE, Some(TABS))], Some(TABS));
    a.quiet();
    mica.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.spawned(), 2, "never started for mail from before the Stop");
}

#[test]
fn a_restart_after_a_stop_now_lets_its_mail_go_to_the_agent() {
    let (rig, a, mover, mica, session) = stopping_tabs(true);
    rig.report(
        &mover,
        &[(BEFORE, Some(TABS)), (AFTER, Some(TABS))],
        Some(TABS),
    );
    a.until(|line| matches!(line, Outbound::MailCleared { .. }));
    a.send(json!({"type":"restart-agent","req":"r","session":session}));
    a.until(|line| matches!(line, Outbound::AgentRestarting { .. }));
    mica.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.spawned(), 3);
    let restarted = rig.fake(2);
    restarted.says(changed(TABS));
    restarted.says(prompt());
    wait_for("the prompt", || prompts(&restarted) == 1);
    let text = the_nudge(&restarted);
    assert!(names_all(&text, &[BEFORE, AFTER]), "{text}");
}

#[test]
fn a_stop_holds_across_a_relaunch_by_the_books_time() {
    use macroharness_sessions::viewer::Remembered;
    use microprotocol::agents::AgentState;
    use microprotocol::resume::RememberedAgent;
    use microprotocol_util::clock::{civil_from_days, LocalTime};
    use std::time::{SystemTime, UNIX_EPOCH};
    // the last harness: TABS stopped an hour ago (a fixed date would
    // pass the book's week and be forgotten at start)
    let stop = SystemTime::now() - Duration::from_secs(3600);
    let epoch = stop.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    // a mail's id is its UTC creation time
    let mail = |at: i64| {
        let (y, m, d) = civil_from_days(at.div_euclid(86_400));
        let s = at.rem_euclid(86_400);
        format!(
            "{y:04}{m:02}{d:02}{:02}{:02}{:02}-arch-ms.md",
            s / 3600,
            s % 3600 / 60,
            s % 60
        )
    };
    let (before, after) = (mail(epoch - 1), mail(epoch + 1));
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    Remembered {
        agents: vec![RememberedAgent {
            microspace: "ms".into(),
            stamp: TABS[..22].into(),
            state: AgentState::Idle,
            changed: Some(LocalTime::at(stop).ymd_hms_offset()),
            stopped: true,
            ..Default::default()
        }],
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    let rig = Rig::over(root, |settings| {
        settings.state_dir = settings.root.join("state");
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    rig.conversation(
        TABS,
        &LocalTime::at(stop - Duration::from_secs(86_400)).iso_seconds(),
    );
    let a = rig.client();
    let mover = rig.mover(&a);
    let spawned = rig.spawned();

    // created a second before the stop: held
    rig.report(&mover, &[(before.as_str(), Some(TABS))], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    assert_eq!(rig.spawned(), spawned);
    // created a second after: it starts
    rig.report(
        &mover,
        &[(before.as_str(), Some(TABS)), (after.as_str(), Some(TABS))],
        None,
    );
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(spawned).launch.args, [TABS]);
}

#[test]
fn a_window_close_holds_mail_from_before_it_as_a_stop_does() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    // its last watcher leaves (the window closed)
    a.send(json!({"type":"detach","session":session}));
    mica.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { .. }));

    rig.report(&mover, &[(BEFORE, Some(TABS))], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    rig.report(&mover, &[(BEFORE, Some(TABS)), (AFTER, Some(TABS))], None);
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(2).launch.args, [TABS]);
}

#[test]
fn mail_by_name_after_a_stop_wakes_its_conversation_and_not_the_recipient() {
    // the 23:06 case: two conversations of one microspace, the one that
    // was stopped gets a message by name; the recipient, running, is
    // not told of it, and the stopped one starts
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    // OLDER runs, and is stopped
    let (session, older) = rig.start(&a);
    older.says(changed(OLDER));
    a.event();
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));
    older.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    // TABS runs, idle, as the recipient
    let (_, tabs) = rig.start(&a);
    tabs.says(changed(TABS));
    tabs.says(prompt());
    let before = rig.spawned();

    rig.report(&mover, &[(AFTER, Some(OLDER))], Some(TABS));
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    let woken = rig.fake(before);
    assert_eq!(woken.launch.args, [OLDER]);
    woken.says(changed(OLDER));
    woken.says(prompt());
    wait_for("the nudge", || prompts(&woken) == 1);
    assert_eq!(prompts(&tabs), 0, "the recipient isn't told of it");
}

#[test]
fn a_shutdown_changes_no_recipient() {
    let rig = Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.stop_timeout = Duration::from_millis(100);
    });
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    wait_for("the follow", || rig.recipients.changes().len() == 1);
    let recipients = rig.recipients.clone();
    rig.shutdown();
    assert_eq!(recipients.changes().len(), 1, "{:?}", recipients.changes());
}

#[test]
fn conversations_lists_each_newest_first_with_its_session_or_lock() {
    const HELD: &str = "2026-11-03-100000+1100-held";
    // no resume queue, so the kept-awake one below is never started
    let rig = Rig::with(|settings| settings.resume = macroharness_spaces::config::Resume::Off);
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    // starred by its agent's `/star`, and kept awake by `/stay-awake`, while
    // inactive: the listing says both (013528)
    let older = rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    std::fs::write(
        older.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,
               "last-active":"2026-11-01T10:00:00+11:00","starred":true,
               "stay-awake":true})
        .to_string(),
    )
    .unwrap();
    let held = rig.conversation(HELD, "2026-11-03T10:00:00+11:00");
    let _lock = hold(&held);
    // archived: never listed
    let archived = rig
        .ms()
        .join(".microspace/convos/z_archive/2026-10-01-100000+1000");
    std::fs::create_dir_all(archived).unwrap();
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();

    let at = |text| microharness_convos::store::iso_epoch(text);
    let expected = vec![
        ConversationInfo {
            location: "ms".into(),
            id: TABS.into(),
            stamp: "2026-11-05-100000+1100".into(),
            short: "tabs".into(),
            slug: Some("tabs".into()),
            last_active: at("2026-11-05T10:00:00+11:00"),
            last_human: None,
            active_elsewhere: false,
            session: Some(session),
            about: None,
            starred: false,
            ..ConversationInfo::default()
        },
        ConversationInfo {
            location: "ms".into(),
            id: HELD.into(),
            stamp: "2026-11-03-100000+1100".into(),
            short: "held".into(),
            slug: Some("held".into()),
            last_active: at("2026-11-03T10:00:00+11:00"),
            last_human: None,
            active_elsewhere: true,
            session: None,
            about: None,
            starred: false,
            status: Some(AgentStatus::ActiveElsewhere),
            ..ConversationInfo::default()
        },
        ConversationInfo {
            location: "ms".into(),
            id: OLDER.into(),
            stamp: OLDER.into(),
            short: "100000".into(),
            slug: None,
            last_active: at("2026-11-01T10:00:00+11:00"),
            last_human: None,
            active_elsewhere: false,
            session: None,
            about: None,
            starred: true,
            stay_awake: true,
            status: Some(AgentStatus::Inactive),
            ..ConversationInfo::default()
        },
    ];
    a.send(json!({"type":"conversations","req":"c","location":"ms"}));
    assert_eq!(
        a.next(),
        Outbound::Conversations {
            req: Some("c".into()),
            items: expected.clone()
        }
    );
    // with no location: every microspace's
    a.send(json!({"type":"conversations"}));
    assert_eq!(
        a.next(),
        Outbound::Conversations {
            req: None,
            items: expected
        }
    );
    // a location that isn't a microspace is refused
    std::fs::create_dir_all(rig.root.path().join("plain")).unwrap();
    for location in ["plain", "../x"] {
        a.send(json!({"type":"conversations","location":location}));
        assert_eq!(a.error(), format!("{location} is not a microspace"));
    }
}

/// agent packages: `rescan` counts a microspace's agents (the old store's
/// and the packages) and their notices, then lists them afresh; a location
/// that isn't a microspace is refused
#[test]
fn a_rescan_counts_the_agents_and_lists_them_afresh() {
    let rig = Rig::new();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    let lost = rig.ms().join("docs/gone.md.agent-test");
    std::fs::create_dir_all(lost.join("conversation")).unwrap();
    std::fs::write(
        lost.join("agent.json"),
        json!({"format":"fx-agent","version":1,"stamp":"2026-11-27-100000+1100","about":"gone.md"}).to_string(),
    )
    .unwrap();
    let a = rig.client();
    a.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert_eq!(
        a.next(),
        Outbound::Rescanned {
            req: Some("r".into()),
            location: "ms".into(),
            agents: 2,
            notices: 1
        }
    );
    let Outbound::Conversations { req: None, items } = a.next() else {
        panic!("not conversations")
    };
    let package = items.iter().find(|item| item.package.is_some()).unwrap();
    assert_eq!(package.package.as_deref(), Some("docs/gone.md.agent-test"));
    assert!(package.lost);
    std::fs::create_dir_all(rig.root.path().join("plain")).unwrap();
    for location in ["plain", "../x"] {
        a.send(json!({"type":"rescan","location":location}));
        assert_eq!(a.error(), format!("{location} is not a microspace"));
    }
}

/// item 102005: an agent stopped from one client (the phone) is seen gone by
/// another (the Mac): it lists as Exiting, its session kept, while its MICA
/// exits with the lock (so `conversations` never calls its conversation
/// another app's); then both are told it ends (`stopped`) and has ended, and
/// `list` drops it
#[test]
fn an_agent_stopped_from_one_client_is_seen_gone_by_another() {
    let rig = Rig::new();
    let dir = rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let (mac, phone) = (rig.client(), rig.client());
    let (session, mica) = rig.start(&mac);
    assert!(matches!(phone.next(), Outbound::SessionStarted { .. }));
    mica.says(changed(TABS));
    mac.event();
    // the exiting MICA's lock, until its exit
    let lock = hold(&dir);

    phone.send(json!({"type":"stop-agent","req":"r","session":session}));
    assert!(matches!(phone.next(), Outbound::AgentStopping { .. }));
    assert!(mica.closed());
    let tabs = |client: &Watcher| {
        client.send(json!({"type":"conversations","location":"ms"}));
        let Outbound::Conversations { items, .. } = client.next() else {
            panic!("not conversations")
        };
        let item = items.into_iter().find(|item| item.id == TABS).unwrap();
        (item.session, item.active_elsewhere)
    };
    assert_eq!(tabs(&mac), (Some(session.clone()), false), "ours while it exits");
    assert_eq!(listed(&phone, &session)["status"], "exiting");

    lock.release();
    mica.events.exited(Some(0));
    for client in [&mac, &phone] {
        assert_eq!(client.next(), ending(&session, EndReason::Stopped));
        assert_eq!(client.next(), ended(&session, EndReason::Stopped, Some(0)));
    }
    assert_eq!(tabs(&phone), (None, false));
    mac.send(json!({"type":"list"}));
    assert_eq!(
        mac.next(),
        Outbound::Sessions {
            req: None,
            sessions: vec![]
        }
    );
}

/// a rig whose mail nudges gather for `settle`
pub(super) fn settling_rig(settle: Duration) -> Rig {
    Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = settle;
        settings.mail_timing.backoff = vec![Duration::from_millis(300), Duration::from_millis(600)];
    })
}

/// the text of the `n`th line the fake MICA got
pub(super) fn nudge_text(fake: &Fake, n: usize) -> String {
    let line = fake.received()[n].clone();
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["origin"], "mail");
    value["text"].as_str().unwrap().to_owned()
}

/// an idle agent on TABS, with `rig`'s mover
pub(super) fn idle_agent(rig: &Rig) -> (Watcher, Fake, Fake) {
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(prompt());
    (a, mover, mica)
}

const NAVI: &str = "20261116000001-navi-ms.md";
const MACS1: &str = "20261116000002-macs-ms.md";
const MACS2: &str = "20261116000003-macs-ms.md";

#[test]
fn the_nudge_names_who_the_mail_is_from() {
    let rig = mail_rig();
    let (_a, mover, mica) = idle_agent(&rig);
    rig.report(&mover, &[(NAVI, None), (MACS1, None), (MACS2, None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(
        nudge_text(&mica, 0),
        format!("{PROMPT}: 3 new (navi, macs ×2){INSTRUCTION}")
    );
}

#[test]
fn an_idle_agents_burst_of_mail_gets_one_nudge() {
    let rig = settling_rig(Duration::from_millis(500));
    let (_a, mover, mica) = idle_agent(&rig);
    rig.report(&mover, &[("m1.md", None)], None);
    std::thread::sleep(Duration::from_millis(150));
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    assert_eq!(prompts(&mica), 0, "still gathering");
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(
        nudge_text(&mica, 0),
        format!("{PROMPT}: 2 new [m1, m2]{INSTRUCTION}")
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(prompts(&mica), 1);
}

#[test]
fn a_turn_that_dies_or_ends_with_the_mail_untouched_is_nudged_again_and_one_that_reads_it_is_not() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, mover, mica) = idle_agent(&rig);
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);

    // the turn fails: the mail is still unhandled, so the idle agent is nudged
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"notice","severity":"error","text":"session limit"}));
    mica.says(prompt());
    wait_for("the second nudge", || prompts(&mica) == 2);
    assert_eq!(
        nudge_text(&mica, 1),
        format!("{PROMPT}: 1 waiting [m1]{INSTRUCTION}")
    );

    // this one ends normally, but the message was never read, replied to or
    // archived: that is a failed nudge too
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(prompt());
    wait_for("the third nudge", || prompts(&mica) == 3);

    // this one reads it: handled, and no more
    mica.says(json!({"type":"title","activity":"working"}));
    ran(&mica, "fx-macromail read -m m1");
    mica.says(prompt());
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(prompts(&mica), 3);
}

/// the `n`th line the fake MICA got
fn received(fake: &Fake, n: usize) -> Value {
    serde_json::from_str(&fake.received()[n]).unwrap()
}

#[test]
fn a_mail_in_prompt_mica_is_sent_the_ids_that_fit_and_a_normal_end_handles_them() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, mover, mica) = idle_agent(&rig);
    let inbox = rig.ms().join(".microspace/mail/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    for (id, size) in [("m1.md", 6000), ("m2.md", 6000), ("m3.md", 13_000)] {
        std::fs::write(inbox.join(id), "x".repeat(size)).unwrap();
    }
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["mail-in-prompt"]}));
    rig.report(&mover, &[("m1.md", None), ("m2.md", None), ("m3.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);
    // the two oldest fit 12 KB; the third, alone past it, never does
    let nudge = received(&mica, 0);
    assert_eq!(nudge["origin"], "mail");
    assert_eq!(nudge["mail_ids"], json!(["m1.md", "m2.md"]));
    // it says the mail is in the turn, not to read it (152202)
    assert!(nudge["text"].as_str().unwrap().ends_with(INSTRUCTION_CARRIED), "{nudge}");

    // the turn ends normally, no mail command run: the carried two are
    // handled, and the third is nudged at once, carried by nothing
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(prompt());
    wait_for("the second nudge", || prompts(&mica) == 2);
    let nudge = received(&mica, 1);
    assert_eq!(nudge["text"], format!("{PROMPT}: 1 waiting [m3]{INSTRUCTION}"));
    assert!(nudge.get("mail_ids").is_none(), "{nudge}");
}

#[test]
fn a_cut_off_turn_handles_none_of_the_mail_it_carried() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, mover, mica) = idle_agent(&rig);
    let inbox = rig.ms().join(".microspace/mail/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("m1.md"), "hi").unwrap();
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["mail-in-prompt"]}));
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);
    assert_eq!(received(&mica, 0)["mail_ids"], json!(["m1.md"]));
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"notice","severity":"error","text":"session limit"}));
    mica.says(prompt());
    wait_for("the second nudge", || prompts(&mica) == 2);
    assert_eq!(received(&mica, 1)["mail_ids"], json!(["m1.md"]));
}

#[test]
fn an_older_micas_nudge_carries_no_ids() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, mover, mica) = idle_agent(&rig);
    let inbox = rig.ms().join(".microspace/mail/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("m1.md"), "hi").unwrap();
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["pause"]}));
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);
    assert!(received(&mica, 0).get("mail_ids").is_none());
}

#[test]
fn reading_or_archiving_a_message_handles_it_even_when_the_turn_dies() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, mover, mica) = idle_agent(&rig);
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);

    mica.says(json!({"type":"title","activity":"working"}));
    ran(&mica, "fx-macromail archive -m m1");
    mica.says(json!({"type":"notice","severity":"error","text":"session limit"}));
    mica.says(prompt());
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(prompts(&mica), 1);
}

#[test]
fn read_new_handles_the_mail_seen_before_it_and_mail_after_it_is_nudged() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, mover, mica) = idle_agent(&rig);
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);

    mica.says(json!({"type":"title","activity":"working"}));
    ran(&mica, "fx-macromail read --new");
    std::thread::sleep(Duration::from_millis(200));
    // m2 lands mid-read: it wasn't seen by the command
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    mica.says(prompt());
    wait_for("the nudge for m2", || prompts(&mica) == 2);
    assert_eq!(
        nudge_text(&mica, 1),
        format!("{PROMPT}: 1 new [m2]{INSTRUCTION}")
    );
}

/// the text of the nudge the fake MICA got, whichever line it is
fn the_nudge(fake: &Fake) -> String {
    let line = fake
        .received()
        .into_iter()
        .find(|line| line.contains(PROMPT))
        .expect("a nudge");
    let value: Value = serde_json::from_str(&line).unwrap();
    value["text"].as_str().unwrap().to_owned()
}

#[test]
fn mail_for_a_conversation_wakes_that_one_and_its_nudge_names_only_its_mail() {
    let rig = mail_rig();
    let (a, mover, tabs) = idle_agent(&rig);
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");

    // the recipient has a running session; one message is for another
    // conversation of the microspace, which has none
    rig.report(&mover, &[(NAVI, Some(OLDER)), (MACS1, None)], Some(TABS));
    wait_for("the recipient's nudge", || prompts(&tabs) == 1);
    assert_eq!(
        the_nudge(&tabs),
        format!("{PROMPT}: 1 new (macs) [20261116000002-macs-ms]{INSTRUCTION}")
    );

    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    let older = rig.fake(2);
    assert_eq!(older.launch.args, [OLDER]);
    older.says(changed(OLDER));
    older.says(prompt());
    wait_for("the addressed nudge", || prompts(&older) == 1);
    assert_eq!(
        the_nudge(&older),
        format!("{PROMPT}: 1 new (navi) [20261116000001-navi-ms]{INSTRUCTION}")
    );
    assert_eq!(prompts(&tabs), 1, "the recipient isn't told of it");
}

#[test]
fn mail_for_a_stopped_conversation_stays_marked_whoever_the_recipient_is() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));

    // The human nominated another conversation: that doesn't wake this one
    rig.report_with(&mover, &[("m1.md", Some(TABS))], Some(OLDER), true);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    rig.report_with(
        &mover,
        &[("m1.md", Some(TABS)), ("m2.md", Some(TABS))],
        Some(OLDER),
        true,
    );
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 2, MailReason::Stopped)
    );
    assert_eq!(rig.spawned(), 2, "no session started for it");
}

// --- mail that found no agent, and the watchdog

/// a mail rig whose stale ladder is short: a message that found no agent is
/// raised again at 300 ms, 600 ms and 1.2 s, then every second
fn stale_rig() -> Rig {
    stale_rig_over(tempfile::tempdir().unwrap(), |_| {})
}

/// `stale_rig` over `root` (one the test prepared), with `tweak` over its
/// settings
fn stale_rig_over(root: tempfile::TempDir, tweak: impl FnOnce(&mut Settings)) -> Rig {
    Rig::over(root, |settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.backoff = vec![Duration::from_millis(300), Duration::from_millis(600)];
        settings.mail_timing.stale = [
            Duration::from_millis(300),
            Duration::from_millis(600),
            Duration::from_millis(1200),
        ]
        .to_vec();
        settings.mail_timing.stale_every = Duration::from_secs(1);
        tweak(settings);
    })
}

#[test]
fn an_agent_that_exits_with_mail_unread_is_no_stop_and_the_watchdog_starts_it_again() {
    let rig = stale_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the mail posted", || {
        listed(&a, &session)["mail"] == json!(1)
    });

    // it dies: the mail is marked as having found no agent, not as stopped
    mica.events.exited(Some(1));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );

    // nobody reports it again; the watchdog starts the agent for it
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    let woken = rig.fake(2);
    assert_eq!(woken.launch.args, [TABS]);
    woken.says(changed(TABS));
    woken.says(prompt());
    wait_for("the nudge", || prompts(&woken) == 1);
    assert_eq!(
        nudge_text(&woken, 0),
        format!("{PROMPT}: 1 new [m1]{INSTRUCTION}")
    );
}

#[test]
fn an_agent_that_read_its_mail_and_kept_it_is_not_started_again_after_it_exits() {
    let rig = stale_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the mail posted", || {
        listed(&a, &session)["mail"] == json!(1)
    });

    // it reads the message, keeps it (waiting on a reply, say), and exits
    ran(&mica, "fx-macromail read -m m1");
    std::thread::sleep(Duration::from_millis(200));
    mica.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::MailWaiting { .. }));

    // past every step of the ladder: no agent is started for it
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(
        rig.spawned(),
        2,
        "the mover and the one agent: none started again"
    );
}

#[test]
fn a_stop_stays_a_stop_through_every_step_of_the_watchdog() {
    let rig = stale_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    a.event();
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));

    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    // past the first two steps of the ladder, and nothing starts
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(rig.spawned(), 2, "a Stop keeps the mail unstarted");
}

#[test]
fn a_mail_start_is_refused_at_the_agent_cap_and_goes_through_when_a_slot_frees() {
    let rig = stale_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let cap = CAP;
    let mut locks: Vec<_> = (1..=cap)
        .map(|n| held(&rig, &format!("2026-11-{n:02}-100000+1100-a{n}"), json!({})))
        .collect();
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );
    assert_eq!(rig.spawned(), 1, "nothing started: the cap's agents are active");

    // a slot frees: the watchdog starts it
    // (a MICA's lock payload outlives its flock: the pid is what counts)
    drop(locks.pop());
    std::fs::write(
        rig.root
            .path()
            .join(format!("ms/.microspace/convos/2026-11-{cap:02}-100000+1100-a{cap}/mica.lock")),
        "",
    )
    .unwrap();
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

/// a `stale_rig` over `root` with an agent cap of 2, both taken by held
/// locks, and mail for `TABS` marked `no-agent`: the rig, its client and the
/// locks
fn full_at_two(
    root: tempfile::TempDir,
    relist: Duration,
) -> (Rig, Watcher, Vec<microharness_convos::Lock>) {
    let rig = stale_rig_over(root, |settings| {
        settings.agent_cap = 2;
        settings.relist = relist;
    });
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let locks: Vec<_> = (1..=2)
        .map(|n| held(&rig, &format!("2026-11-{n:02}-100000+1100-a{n}"), json!({})))
        .collect();
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );
    (rig, a, locks)
}

/// the macrospace's own config under `root`, `[macroharness]` with `line`
fn macrospace_config(root: &std::path::Path, line: &str) {
    let dir = root.join(".macrospace");
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!(
        "format = \"fx-macrospace-config\"\nversion = 2\n[macroharness]\n{line}\n"
    );
    std::fs::write(dir.join("config.toml"), text).unwrap();
}

#[test]
fn a_mail_start_is_refused_at_the_settings_agent_cap() {
    let (rig, _a, _locks) = full_at_two(tempfile::tempdir().unwrap(), Duration::ZERO);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(rig.spawned(), 1, "nothing started: two agents are the cap");
}

#[test]
fn the_cap_is_read_again_from_the_config_and_a_bad_one_keeps_the_last() {
    // the cap of 2 in the config from the start, so every tick reads 2
    // until the bad one, however long the setup takes
    let root = tempfile::tempdir().unwrap();
    macrospace_config(root.path(), "agents-per-microspace = 2");
    let (rig, a, _locks) = full_at_two(root, Duration::from_millis(100));
    // not a cap: the last one (2, the config's) stands, not the default
    macrospace_config(rig.root.path(), "agents-per-microspace = 0");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(rig.spawned(), 1, "a bad config keeps the cap at 2");
    // a cap of 3 makes room: the watchdog starts it
    macrospace_config(rig.root.path(), "agents-per-microspace = 3");
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

#[test]
fn mail_that_found_no_agent_is_raised_again_when_it_grows() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.spawner.fail.store(true, Ordering::SeqCst);
    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );

    // the start works now; more mail raises it at once (the stale ladder of
    // this rig is minutes long)
    rig.spawner.fail.store(false, Ordering::SeqCst);
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

#[test]
fn a_start_that_failed_is_tried_again_by_the_watchdog_when_the_mail_is_stale() {
    let rig = stale_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.spawner.fail.store(true, Ordering::SeqCst);
    rig.report(&mover, &[("m1.md", None)], None);
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );
    // no new mail and no new report: only the clock
    rig.spawner.fail.store(false, Ordering::SeqCst);
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

// --- urgent mail ---

const URGENT: &str = "20261122050312-arch-ms.md";
const URGENT2: &str = "20261122050400-arch-ms.md";

impl Rig {
    /// the mover reports `ms`'s inbox: `plain` messages, and `urgent` ones
    /// (subject `Stop`)
    fn report_urgent(&self, mover: &Fake, plain: &[&str], urgent: &[&str]) {
        self.write_inbox(plain.iter().chain(urgent.iter()).copied());
        let messages: Vec<Value> = plain
            .iter()
            .map(|id| json!({"id":id}))
            .chain(
                urgent
                    .iter()
                    .map(|id| json!({"id":id,"urgent":true,"subject":"Stop"})),
            )
            .collect();
        mover.says(json!({"type":"microboxes","microboxes":[{
            "path":self.ms().display().to_string(),"address":"ms","state":"ok",
            "waiting":0,"held":0,"inbox":messages.len(),"inbox_messages":messages}]}));
    }
}

/// the `urgent-mail` lines the fake MICA got
fn urgent_lines(fake: &Fake) -> Vec<Value> {
    fake.received()
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["type"] == "urgent-mail")
        .collect()
}

#[test]
fn urgent_mail_reaches_a_working_agent_mid_turn_once_within_the_gap() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    a.event();

    rig.report_urgent(&mover, &["m1.md"], &[URGENT]);
    wait_for("the urgent line", || urgent_lines(&mica).len() == 1);
    let stem = URGENT.strip_suffix(".md").unwrap();
    assert_eq!(
        urgent_lines(&mica)[0],
        json!({"type":"urgent-mail","ids":[URGENT],"text":format!(
            "[urgent mail from arch: \"Stop\" ({stem}). Read it now (fx-macromail read --message {stem}), then decide whether to change course before your next step.]"
        )})
    );
    assert_eq!(prompts(&mica), 0, "the nudge waits for the prompt");

    // more urgent mail inside the gap: no second line yet
    rig.report_urgent(&mover, &["m1.md"], &[URGENT, URGENT2]);
    a.quiet();
    assert_eq!(urgent_lines(&mica).len(), 1);

    // at the prompt, the nudge names the urgent mail first
    mica.says(prompt());
    wait_for("the nudge", || prompts(&mica) == 1);
    let nudge = mica
        .received()
        .into_iter()
        .find(|line| line.contains(PROMPT))
        .unwrap();
    // `m1` has no sender in its id: no name for it
    assert!(nudge.contains("3 new (2 urgent from arch)"), "{nudge}");
}

#[test]
fn an_idle_agent_gets_the_nudge_not_an_urgent_line() {
    let rig = mail_rig();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(prompt());

    rig.report_urgent(&mover, &[], &[URGENT]);
    // the line would go before the nudge, in the same report's handling
    wait_for("the nudge", || prompts(&mica) == 1);
    assert!(urgent_lines(&mica).is_empty());
    let nudge = mica.received().pop().unwrap();
    assert!(nudge.contains("1 new (1 urgent from arch)"), "{nudge}");
}

/// a limited agent of `TABS` at its prompt, held in the resume queue, with
/// the mover; `before` is what MICA says first (its figures, say)
fn limited_with_mail(rig: &Rig, limit: Value, before: &[Value]) -> (Watcher, Fake, Fake) {
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    for line in before {
        mica.says(line.clone());
    }
    mica.says(limit);
    mica.says(prompt());
    a.settle();
    (a, mover, mica)
}

fn credit_limit() -> Value {
    json!({"type":"limit","limit":{"kind":"credit","provider":"anthropic-opus"}})
}

#[test]
fn a_limited_agents_mail_goes_as_one_probe_then_waits_for_its_floor_or_the_lift() {
    let rig = mail_rig();
    let (a, mover, mica) = limited_with_mail(&rig, credit_limit(), &[]);

    // the first mail wakes it: one nudge, as a probe (no figure stops it)
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the probe", || prompts(&mica) == 1);
    // its turn is refused: limited again, back at its prompt
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(credit_limit());
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());

    // still limited: more mail, urgent too, waits within the floor
    rig.report_urgent(&mover, &["m1.md"], &[URGENT]);
    rig.report_urgent(&mover, &["m1.md", "m2.md"], &[URGENT]);
    a.settle();
    assert_eq!(prompts(&mica), 1, "no second probe before the floor");
    assert!(urgent_lines(&mica).is_empty());

    // the lift: one nudge covers what came after the probe
    mica.says(json!({"type":"limit"}));
    wait_for("the nudge", || prompts(&mica) == 2);
    a.settle();
    assert_eq!(prompts(&mica), 2);
}

#[test]
fn a_probe_that_works_gets_no_second_nudge_on_the_lift() {
    let rig = mail_rig();
    let (a, mover, mica) = limited_with_mail(&rig, credit_limit(), &[]);
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the probe", || prompts(&mica) == 1);

    // its turn runs: the limit lifts, and the nudge it had covers the mail
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"limit"}));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    a.settle();
    assert_eq!(prompts(&mica), 1);
}

#[test]
fn no_probe_while_the_limits_own_figure_is_rejected_with_a_reset_ahead() {
    let rig = mail_rig();
    let reset = LocalTime::now().epoch + 3600;
    let figure = json!({
        "type":"usage-limits","source":"claude-subscription","observed_at":LocalTime::now().epoch,
        "status":"rejected","resets_at":reset,"limiting_window":"five_hour",
        "windows":[{"name":"five_hour","status":"rejected","utilization":1.0,"resets_at":reset}]
    });
    let limit = json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":reset}});
    let (a, mover, mica) = limited_with_mail(&rig, limit, &[figure]);
    rig.report(&mover, &[("m1.md", None)], None);
    a.settle();
    assert_eq!(prompts(&mica), 0, "the figure says it would be refused");

    // the lift: the nudge
    mica.says(json!({"type":"limit"}));
    wait_for("the nudge", || prompts(&mica) == 1);
}

/// `mail_rig`, with the pacer holding (policy `finish`, a macrospace)
fn paced_mail_rig() -> Rig {
    let rig = Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.backoff = vec![Duration::from_millis(300), Duration::from_millis(600)];
        settings.pacing.policy = Some(Policy::Finish);
    });
    std::fs::create_dir_all(rig.root.path().join(".macrospace")).unwrap();
    rig
}

/// how many times a limited agent was woken: mail nudges, and tries (the
/// harness's empty line)
fn wakes(fake: &Fake) -> usize {
    let tries = fake
        .received()
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "line" && line["text"] == "" && line["origin"] == "harness")
        .count();
    prompts(fake) + tries
}

#[test]
fn a_stale_rejected_figure_lets_one_probe_through_even_with_the_pacer_stopped() {
    // 044714: the figure, rejected 11 minutes ago, is never refreshed while
    // every agent is held; one probe goes to find out
    let rig = paced_mail_rig();
    let now = LocalTime::now().epoch;
    let reset = now + 3600;
    let figure = json!({
        "type":"usage-limits","source":"claude-subscription","observed_at":now - 660,
        "status":"rejected","resets_at":reset,"limiting_window":"five_hour",
        "windows":[{"name":"five_hour","status":"rejected","utilization":1.0,"resets_at":reset}]
    });
    let limit = json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":reset}});
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(figure);
    mica.says(limit.clone());
    // the pacer is stopped by the rejected figure
    let pacing = super::pacing::pacing_until(&rig.client(), |pacing| pacing.speed == Speed::Stopped);
    assert_eq!(pacing.slots, 0);
    // the mail waits for its prompt, so the prompt sends its nudge before the
    // queue's check could try it: the wake is the mail's probe
    rig.report(&mover, &[("m1.md", None)], None);
    a.settle();
    mica.says(prompt());
    wait_for("the probe", || prompts(&mica) == 1);
    assert_eq!(wakes(&mica), 1, "the mail's nudge, no try");

    // still rejected: limited again, back at its prompt
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(limit);
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    rig.report(&mover, &[("m1.md", None), ("m2.md", None)], None);
    a.settle();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(wakes(&mica), 1, "one probe per wait, across the queue");
}

/// whether the session has mail's nudge queued
fn mail_queued(a: &Watcher, session: &str) -> bool {
    listed(a, session)["queued"]
        .as_array()
        .is_some_and(|queued| queued.iter().any(|entry| entry["source"] == "mail"))
}

/// a working agent on `TABS` with mail for it posted (its nudge queued):
/// the client, the mover, the session and its fake
fn posted_to_a_working_agent(rig: &Rig) -> (Watcher, Fake, String, Fake) {
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("posted to it", || mail_queued(&a, &session));
    (a, mover, session, mica)
}

/// archive `id` as the agent's own end-of-turn check does: its file goes
fn archive(rig: &Rig, id: &str) {
    std::fs::remove_file(rig.ms().join(".microspace/mail/inbox").join(id)).unwrap();
}

#[test]
fn a_nudge_for_mail_archived_since_it_was_queued_is_never_sent_but_new_mail_is_nudged() {
    let rig = mail_rig();
    let (a, mover, session, mica) = posted_to_a_working_agent(&rig);
    archive(&rig, "m1.md");
    // the archive is not reported yet: the prompt finds the nudge stale
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    a.settle();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(prompts(&mica), 0, "no nudge for archived mail");
    assert!(!mail_queued(&a, &session));
    // a new message is nudged as usual
    rig.report(&mover, &[("m2.md", Some(TABS))], None);
    wait_for("the nudge for the new mail", || prompts(&mica) == 1);
    assert!(the_nudge(&mica).contains("m2"), "{}", the_nudge(&mica));
}

#[test]
fn a_stopped_agents_stale_nudge_is_withdrawn_at_the_carry_on_with_no_agent_line_between() {
    // `submit_if_idle` runs on the carry-on, a client's line: only its own
    // check can see the archive (053319)
    let rig = mail_rig();
    let (a, _mover, session, mica) = posted_to_a_working_agent(&rig);
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    wait_for("the stop", || listed(&a, &session).get("stop").is_some());
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    a.settle();
    assert_eq!(prompts(&mica), 0, "held by the stop");
    archive(&rig, "m1.md");
    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    a.settle();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(prompts(&mica), 0, "no nudge for archived mail");
    assert!(!mail_queued(&a, &session));
}

#[test]
fn when_part_of_the_mail_is_archived_the_nudge_names_only_what_is_left() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    rig.report(&mover, &[("m1.md", Some(TABS)), ("m2.md", Some(TABS))], None);
    a.settle();
    archive(&rig, "m1.md");
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    wait_for("the nudge", || prompts(&mica) == 1);
    let nudge = the_nudge(&mica);
    assert!(nudge.contains("m2") && !nudge.contains("m1"), "{nudge}");
}

#[test]
fn a_posted_key_moves_to_the_session_that_names_its_conversation_and_its_nudge_goes_too() {
    let rig = mail_rig();
    let (a, _mover, first, one) = posted_to_a_working_agent(&rig);

    // another session names the key's conversation: the re-check moves the
    // key there, and the first one's nudge is withdrawn
    let b = rig.client();
    let (_second, two) = rig.start(&b);
    two.says(changed(TABS));
    wait_for("taken from the first", || !mail_queued(&a, &first));
    two.says(prompt());
    wait_for("the second's nudge", || prompts(&two) == 1);
    one.says(json!({"type":"title","activity":"idle"}));
    one.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(prompts(&one), 0, "{:?}", one.received());
    assert_eq!(rig.spawned(), 3, "no agent started");
}

#[test]
fn a_posted_key_whose_session_switches_away_finds_no_agent_and_starts_none() {
    let rig = mail_rig();
    let (a, _mover, first, one) = posted_to_a_working_agent(&rig);

    // its session switches, and none is on the key's conversation: the key
    // finds no agent, and none is started on the conversation it left
    one.says(changed(OLDER));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::NoAgent)
    );
    assert!(!mail_queued(&a, &first));
    one.says(json!({"type":"title","activity":"idle"}));
    one.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(prompts(&one), 0, "{:?}", one.received());
    assert_eq!(rig.spawned(), 2, "no agent started");
}

/// a switch to another agent (`/agent X`) is booked as a stop: the mail
/// posted to the old agent is held, and a new message starts it again in
/// the background, with every message in its nudge
#[test]
fn mail_posted_to_an_agent_that_switches_away_is_held_then_new_mail_starts_it() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(OLDER, "2026-11-01T10:00:00+11:00");
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, old) = rig.start(&a);
    old.says(changed(TABS));
    a.event();
    rig.report(&mover, &[(BEFORE, Some(TABS))], Some(TABS));

    // it switches to `OLDER`: its mail waits, marked stopped
    old.says(json!({"type":"switch-requested","agent":OLDER}));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::MailWaiting { .. })),
        waiting(Some(TABS), 1, MailReason::Stopped)
    );
    old.events.exited(Some(0));
    a.until(|line| matches!(line, Outbound::SessionEnded { session: on, .. } if *on == session));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.spawned(),
        3,
        "the new agent only: held mail starts none"
    );

    // a new message: the old agent starts with no watcher, and its nudge
    // names the held message too
    rig.report(
        &mover,
        &[(BEFORE, Some(TABS)), (AFTER, Some(TABS))],
        Some(TABS),
    );
    wait_for("the old agent started", || rig.spawned() == 4);
    let woken = rig.fake(3);
    assert_eq!(woken.launch.args, [TABS]);
    woken.says(changed(TABS));
    woken.says(prompt());
    wait_for("the prompt", || prompts(&woken) == 1);
    let text = the_nudge(&woken);
    assert!(names_all(&text, &[BEFORE, AFTER]), "{text}");
}

#[test]
fn each_mark_new_changed_or_gone_is_one_log_line() {
    use super::super::mail::mark_lines;
    use macroharness_prompts::mail::{Key, Target};
    use std::collections::BTreeMap;
    let key = |target: Target| Key {
        microspace: "ms".into(),
        target,
    };
    let tabs = key(Target::Conversation("tabs".into()));
    let new = key(Target::New);
    let before = BTreeMap::from([(new, (MailReason::NoAgent, 1))]);
    let now = BTreeMap::from([(tabs.clone(), (MailReason::Stopped, 2))]);
    assert_eq!(
        mark_lines(&before, &now),
        [
            "mail: ms's mail for tabs held (stopped), 2 waiting",
            "mail: ms's mail for a new agent no longer held",
        ]
    );
    assert!(mark_lines(&now, &now).is_empty(), "no change, no line");
    let more = BTreeMap::from([(tabs, (MailReason::Stopped, 3))]);
    assert_eq!(
        mark_lines(&now, &more),
        ["mail: ms's mail for tabs held (stopped), 3 waiting"]
    );
}

// low mail starts no inactive agent (075434)

/// the mover reports `ms`'s inbox: `low` ids sent low, `normal` ones not
fn report_kinds(rig: &Rig, mover: &Fake, normal: &[&str], low: &[&str]) {
    rig.write_inbox(normal.iter().chain(low.iter()).copied());
    let messages: Vec<Value> = normal
        .iter()
        .map(|id| json!({"id":id}))
        .chain(low.iter().map(|id| json!({"id":id,"low":true})))
        .collect();
    let inbox = json!({"path":rig.ms().display().to_string(),"address":"ms","state":"ok",
        "waiting":0,"held":0,"inbox":messages.len(),"inbox_messages":messages});
    mover.says(json!({"type":"microboxes","microboxes":[inbox]}));
}

#[test]
fn low_mail_alone_starts_no_agent_but_normal_mail_starts_one_and_takes_the_low_with_it() {
    let rig = mail_rig();
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);

    // low alone, reported again: no agent
    report_kinds(&rig, &mover, &[], &["m1.md"]);
    report_kinds(&rig, &mover, &[], &["m1.md"]);
    a.quiet();
    assert_eq!(rig.spawned(), 1, "only the mover");

    // normal mail comes: the agent starts, and its nudge names both
    report_kinds(&rig, &mover, &["m2.md"], &["m1.md"]);
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    let mica = rig.fake(1);
    mica.says(changed(TABS));
    mica.says(prompt());
    wait_for("the prompt", || prompts(&mica) == 1);
    assert!(
        mica.received().iter().any(|line| line.contains("m1") && line.contains("m2")),
        "{:?}",
        mica.received()
    );
}

#[test]
fn low_mail_starts_an_agent_at_its_ceiling() {
    let rig = Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.low_max = Duration::from_millis(300);
    });
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);

    report_kinds(&rig, &mover, &[], &["m1.md"]);
    a.quiet();
    assert_eq!(rig.spawned(), 1, "only the mover");
    // no second report: the hub's own clock releases it at the ceiling
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
}

// --- the Red Alert record (142614, `hub::red_alert`)

const ALERT_RECORD: &str =
    "topic = \"the cap\"\nstarted = \"2026-12-15T22:19:00+08:00\"\nby = \"human\"\n";

/// a mail rig whose Red Alert record is at the returned path (not written)
fn alert_rig(lock_check: Duration) -> (Rig, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("red-alert.toml");
    // the folder lives as long as the test process
    std::mem::forget(dir);
    let file = path.clone();
    let rig = Rig::with(move |settings| {
        settings.mail_prompts = true;
        settings.lock_check = lock_check;
        settings.mail_timing.settle = Duration::ZERO;
        settings.red_alert_file = Some(file.clone());
    });
    (rig, path)
}

#[test]
fn the_red_alert_record_is_on_only_when_it_parses_with_a_topic() {
    use macroharness_wire::wire::RedAlert;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("red-alert.toml");
    let read = super::super::red_alert::read;
    assert_eq!(read(&path), None, "missing");
    std::fs::write(&path, "garbled {{").unwrap();
    assert_eq!(read(&path), None, "garbled");
    std::fs::write(&path, "topic = \"  \"\n").unwrap();
    assert_eq!(read(&path), None, "empty topic");
    std::fs::write(&path, ALERT_RECORD).unwrap();
    assert_eq!(
        read(&path),
        Some(RedAlert {
            topic: "the cap".into(),
            started: "2026-12-15T22:19:00+08:00".into(),
            by: "human".into(),
            builds: None,
            held: Vec::new(),
        })
    );
}

#[test]
fn urgent_mail_waits_for_an_agent_the_red_alert_stopped() {
    let (rig, path) = alert_rig(Duration::from_millis(50));
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    a.event();
    // the alert goes on, and the hub says so
    std::fs::write(&path, ALERT_RECORD).unwrap();
    a.until(|line| matches!(line, Outbound::RedAlert { alert: Some(_) }));

    // the alert stopped the agent (090533): it takes no line, urgent or not, until let go
    // the hub's told every client who it holds: the agent is marked now
    a.until(|line| matches!(line, Outbound::RedAlert { alert: Some(alert) } if !alert.held.is_empty()));
    rig.report_urgent(&mover, &["m1.md"], &[URGENT]);
    a.settle();
    assert_eq!(urgent_lines(&mica).len(), 0, "held: its agent is stopped");
}

#[test]
fn clients_are_told_when_a_red_alert_starts_and_ends() {
    let (rig, path) = alert_rig(Duration::from_millis(50));
    let a = rig.client();
    std::fs::write(&path, ALERT_RECORD).unwrap();
    let on = a.until(|line| matches!(line, Outbound::RedAlert { alert: Some(_) }));
    assert!(
        matches!(&on, Outbound::RedAlert { alert: Some(alert) }
            if alert.topic == "the cap" && alert.started == "2026-12-15T22:19:00+08:00"),
        "{on:?}"
    );
    std::fs::remove_file(&path).unwrap();
    a.until(|line| matches!(line, Outbound::RedAlert { alert: None }));
}

#[test]
fn a_urgent_line_held_by_the_gap_goes_when_a_red_alert_starts_on_a_quiet_hub() {
    let (rig, path) = alert_rig(Duration::from_secs(3600));
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    let (_session, mica) = rig.start(&a);
    mica.says(changed(TABS));
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    a.event();

    rig.report_urgent(&mover, &["m1.md"], &[URGENT]);
    wait_for("the first urgent line", || urgent_lines(&mica).len() == 1);
    rig.report_urgent(&mover, &["m1.md"], &[URGENT, URGENT2]);
    a.quiet();
    assert_eq!(urgent_lines(&mica).len(), 1, "held by the gap");

    // nothing else wakes the hub: its own look at the record must
    std::fs::write(&path, ALERT_RECORD).unwrap();
    let wrote = Instant::now();
    wait_for("the held line", || urgent_lines(&mica).len() == 2);
    assert!(
        wrote.elapsed() < Duration::from_secs(3),
        "the hub looked late: {:?}",
        wrote.elapsed()
    );
}

#[test]
fn mail_starts_no_agent_while_a_red_alert_is_on() {
    let (rig, path) = alert_rig(Duration::from_millis(50));
    std::fs::create_dir_all(rig.ms().join(".microspace/mail")).unwrap();
    rig.conversation(TABS, "2026-11-05T10:00:00+11:00");
    let a = rig.client();
    let mover = rig.mover(&a);
    std::fs::write(&path, ALERT_RECORD).unwrap();
    a.until(|line| matches!(line, Outbound::RedAlert { alert: Some(_) }));

    rig.report(&mover, &[("m1.md", None)], None);
    // the mail waits, told as having no agent
    a.until(|line| matches!(line, Outbound::MailWaiting { reason: MailReason::NoAgent, .. }));
    assert_eq!(rig.spawned(), 1, "only the mover: no agent started for the mail");
}
