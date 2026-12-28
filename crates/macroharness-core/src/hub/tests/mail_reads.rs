//! Reads of mail by any route (000032): a call that reads mail counts only
//! when its result comes back ok, and a `mail-deliver` nudges at once.
//! - **Before 000032:** the hub counted a command at its banner, and no
//!   other route; the tests of the routes, the failed command, the missing
//!   result and the `mail-deliver` fail on it

use super::mail::{began, called, idle_agent, nudge_text, prompts, settling_rig};
use super::*;
use macroharness_prompts::mail::{INSTRUCTION, PROMPT};

/// an idle agent nudged once about `m1`
fn nudged(rig: &Rig) -> (Watcher, Fake, Fake) {
    let (a, mover, mica) = idle_agent(rig);
    rig.report(&mover, &[("m1.md", None)], None);
    wait_for("the nudge", || prompts(&mica) == 1);
    mica.says(json!({"type":"title","activity":"working"}));
    (a, mover, mica)
}

/// the turn ends; the mail was handled: no nudge comes after the backoff
fn ends_handled(mica: &Fake) {
    mica.says(prompt());
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(prompts(mica), 1, "nudged again");
}

/// the turn ends; the mail was not handled: it is nudged again
fn ends_unhandled(mica: &Fake) {
    mica.says(prompt());
    wait_for("the second nudge", || prompts(mica) == 2);
    assert_eq!(
        nudge_text(mica, 1),
        format!("{PROMPT}: 1 waiting [m1]{INSTRUCTION}")
    );
}

#[test]
fn a_mail_read_of_new_mail_handles_it() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, _mover, mica) = nudged(&rig);
    called(&mica, "mcp__mica__mail-read", json!({"new":true}), true);
    ends_handled(&mica);
}

#[test]
fn a_failed_mail_read_handles_nothing() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, _mover, mica) = nudged(&rig);
    called(&mica, "mcp__mica__mail-read", json!({"new":true}), false);
    ends_unhandled(&mica);
}

#[test]
fn a_failed_command_read_handles_nothing() {
    // the EPERM of 154105: the command ran, and failed
    let rig = settling_rig(Duration::ZERO);
    let (_a, _mover, mica) = nudged(&rig);
    let command = json!({"command":"fx-macromail read -m m1"});
    called(&mica, "mcp__mica__run-shell", command, false);
    ends_unhandled(&mica);
}

#[test]
fn a_call_whose_result_never_comes_handles_nothing() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, _mover, mica) = nudged(&rig);
    began(&mica, "mcp__mica__run-shell", json!({"command":"fx-macromail read -m m1"}));
    ends_unhandled(&mica);
}

#[test]
fn a_mail_reply_handles_the_message_it_answers() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, _mover, mica) = nudged(&rig);
    let reply = json!({"message":"m1","body":"---\nsubject: re\n---\nok"});
    called(&mica, "mcp__mica__mail-reply", reply, true);
    ends_handled(&mica);
}

#[test]
fn a_read_file_of_the_message_handles_it_by_any_path() {
    for path in [
        "$/.microspace/mail/inbox/m1.md",
        ".microspace/mail/inbox/m1.md",
        "/home/user/ms/.microspace/mail/inbox/m1.md",
        "$/.microspace/mail/archive/m1.md",
    ] {
        let rig = settling_rig(Duration::ZERO);
        let (_a, _mover, mica) = nudged(&rig);
        called(&mica, "mcp__mica__read-file", json!({"path":path}), true);
        mica.says(prompt());
        std::thread::sleep(Duration::from_millis(1000));
        assert_eq!(prompts(&mica), 1, "nudged again after reading {path}");
    }
}

#[test]
fn a_listing_of_the_inbox_handles_nothing() {
    let rig = settling_rig(Duration::ZERO);
    let (_a, _mover, mica) = nudged(&rig);
    let path = json!({"path":"$/.microspace/mail/inbox/"});
    called(&mica, "mcp__mica__read-file", path, true);
    ends_unhandled(&mica);
}

#[test]
fn a_mail_deliver_nudges_backed_off_mail_at_once() {
    let rig = Rig::with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        // a failed nudge waits a minute
        settings.mail_timing.backoff = vec![Duration::from_secs(60)];
    });
    let (_a, _mover, mica) = nudged(&rig);
    // the turn ends with m1 unread: backed off
    mica.says(prompt());
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(prompts(&mica), 1);
    // a `mail-deliver`: nudged now, not in a minute
    mica.says(json!({"type":"mover-deliver","req":"d1"}));
    wait_for("the nudge on mail-deliver", || prompts(&mica) == 2);
    // (the line's answer comes to MICA too: the nudge is found by its text)
    let nudge = format!("{PROMPT}: 1 waiting [m1]{INSTRUCTION}");
    let last = mica
        .received()
        .into_iter()
        .rfind(|line| line.contains(PROMPT))
        .unwrap();
    let last: Value = serde_json::from_str(&last).unwrap();
    assert_eq!(last["text"], nudge.as_str());
}
